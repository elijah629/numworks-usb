//! N0120-specific, polled DWC2 device controller.
//! Standard requests, descriptors and transfer state are owned by usb-device.
//! Hardware sequences based on the DWC2 register interface and observed
//! N0120 configuration; see docs/driver.md.
use core::{cell::UnsafeCell, sync::atomic::{AtomicBool, Ordering}};
use usb_device::{bus::{PollResult, UsbBus, UsbBusAllocator}, endpoint::{EndpointAddress, EndpointType}, UsbDirection, UsbError, Result};
use crate::{model::*, peripheral::{read, write, modify, uptime_ms}, packet::{Packet, Kind}};

const GAHBCFG:u32=0x008;
const GUSBCFG:u32=0x00c;
const GRSTCTL:u32=0x010;
const GINTSTS:u32=0x014;
const GINTMSK:u32=0x018;
const GRXSTSR:u32=0x01c;
const GRXSTSP:u32=0x020;
const GRXFSIZ:u32=0x024;
const GNPTXFSIZ:u32=0x028;
const GCCFG:u32=0x038;
const DCFG:u32=0x800;
const DCTL:u32=0x804;
const DSTS:u32=0x808;
const DIEPMSK:u32=0x810;
const DOEPMSK:u32=0x814;
const DAINTMSK:u32=0x81c;
const IN_CTL:u32=0x900;
const IN_INT:u32=0x908;
const IN_SIZE:u32=0x910;
const IN_FREE:u32=0x918;
const OUT_CTL:u32=0xb00;
const OUT_INT:u32=0xb08;
const OUT_SIZE:u32=0xb10;
const PCGCCTL:u32=0xe00;
const FIFO0:u32=0x1000;
const RXFLVL:u32=1<<4;
const SUSPEND:u32=1<<11;
const USBRST:u32=1<<12;
const ENUMDNE:u32=1<<13;
const IEPINT:u32=1<<18;
const OEPINT:u32=1<<19;
const WAKE:u32=1<<31;
pub(crate) const EVENTS:u32=RXFLVL|SUSPEND|USBRST|ENUMDNE|IEPINT|OEPINT|WAKE;
const STALL:u32=1<<21;
const CNAK:u32=1<<26;
const SNAK:u32=1<<27;
const EPENA:u32=1<<31;
const PKTCNT:u32=1<<19;
const XFRC:u32=1;
const AHB_IDLE:u32=1<<31;
const RX_FLUSH:u32=1<<4;
const TX_FLUSH:u32=1<<5;
const CORE_RESET:u32=1;
const WAIT_LIMIT:usize=100_000;
const FIFO_DRAIN_LIMIT:usize=16;
const RX_BASE:u32=128;
const TX_WORDS:u32=16;
const ACTIVE:u32=1<<15;
const DATA0:u32=1<<28;
fn epreg(base:u32,n:usize)->u32{base+0x20*n as u32}
fn fifo(n:usize)->u32{FIFO0+0x1000*n as u32}
fn txsize(n:usize)->u32{if n==0{GNPTXFSIZ}else{0x100+4*n as u32}}
fn pktmask(n:usize)->u32{if n==0{PKTCNT}else{0x3ff<<19}}
#[derive(Clone,Copy)]
struct Config{mps:u16,ty:EndpointType}
impl Config{fn ctl(self,n:usize)->u32{if n==0{match self.mps{64=>0,32=>1,16=>2,_=>3}}else{ACTIVE|DATA0|((self.ty.to_bm_attributes() as u32&3)<<18)|u32::from(self.mps)}}}


#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ControllerFault { None=0, ClockOrResetTimeout=1, FifoTimeout=2, UnexpectedSpeed=3, UnexpectedPacket=4 }

struct State {
    packets:[Packet;ENDPOINT_COUNT],
    in_pending:u16,
    in_complete:u16,
    setup_complete:bool,
    out_rearm:u16,
    fault:ControllerFault,
    ins:[Option<Config>;ENDPOINT_COUNT],
    outs:[Option<Config>;ENDPOINT_COUNT],
    directions:u32,
    max_in:usize,
    trdt:u32,
    reconnect_at:Option<u32>,
    suspended_at:Option<u32>,
    remote_signaled:bool,
}
impl State {
    fn new(trdt:u32,directions:u32,max_in:usize)->Self {
        Self {packets:core::array::from_fn(|_|Packet::new()),in_pending:0,in_complete:0,setup_complete:false,out_rearm:0,
            fault:ControllerFault::None,ins:[None;ENDPOINT_COUNT],outs:[None;ENDPOINT_COUNT],directions,max_in,trdt,reconnect_at:None,suspended_at:None,remote_signaled:false}
    }
    fn clear_transfer(&mut self) {
        for p in &mut self.packets{p.clear();}
        self.in_pending=0; self.in_complete=0;
        self.setup_complete=false; self.out_rearm=0;
    }
    fn fail(&mut self,fault:ControllerFault) {
        self.fault=fault;
        self.reconnect_at=None;self.suspended_at=None;self.remote_signaled=false;
        self.clear_transfer();
        modify(DCTL,1,2);
        write(GINTMSK,0);
        modify(GAHBCFG,1,0);
    }
}

/// The only hardware backend. Creation is restricted to a preflighted session.
/// All shared state and register accesses are serialized by this bus's lock.
pub struct N0120Bus { locked:AtomicBool, state:UnsafeCell<State> }
// SAFETY: every shared access to State and the controller is protected by
// the private atomic exclusion guard. Session construction separately
// requires exclusive ownership of the physical peripheral.
unsafe impl Sync for N0120Bus {}
struct Unlock<'a>(&'a AtomicBool);
impl Drop for Unlock<'_> { fn drop(&mut self){self.0.store(false,Ordering::Release);} }
impl N0120Bus {
    pub(crate) fn new(trdt:u32,directions:u32,max_in:usize)->UsbBusAllocator<Self> {
        UsbBusAllocator::new(Self {locked:AtomicBool::new(false),state:UnsafeCell::new(State::new(trdt,directions,max_in))})
    }
    fn with<R>(&self,f:impl FnOnce(&mut State)->R)->R {
        assert!(self.locked.compare_exchange(false,true,Ordering::Acquire,Ordering::Relaxed).is_ok(),
            "reentrant USB controller access");
        let _guard=Unlock(&self.locked);
        // SAFETY: exclusive access until guard drops; no reference escapes.
        f(unsafe{&mut *self.state.get()})
    }
    pub fn endpoint_guards_intact(&self)->bool {self.with(|s|s.packets.iter().all(Packet::guards_intact))}
    pub fn fault(&self)->ControllerFault {self.with(|s|s.fault)}
    /// Device-level wakeup eligibility is checked by the public wrapper.
    pub(crate) fn signal_remote_wakeup(&self)->Result<()> {
        self.with(|s|{
            if s.fault!=ControllerFault::None||s.reconnect_at.is_some()||s.remote_signaled||read(DSTS)&1==0{return Err(UsbError::InvalidState);}
            let since=s.suspended_at.ok_or(UsbError::InvalidState)?;
            if uptime_ms().wrapping_sub(since)<5{return Err(UsbError::WouldBlock);}
            s.remote_signaled=true;
            modify(DCTL,0,1);
            let start=uptime_ms();let mut elapsed=false;
            // Keep the PHY clock live. Use the known Epsilon monotonic SVC,
            // not firmware sleep. Clear RWUSIG even on a stalled timer.
            for _ in 0..100_000{if uptime_ms().wrapping_sub(start)>=2{elapsed=true;break;}core::hint::spin_loop();}
            modify(DCTL,1,0);
            if elapsed{Ok(())}else{Err(UsbError::InvalidState)}
        })
    }
    fn endpoint_valid(s:&State,ep:EndpointAddress)->bool {
        ep.index()<ENDPOINT_COUNT && if ep.is_in(){s.ins[ep.index()].is_some()}else{s.outs[ep.index()].is_some()}
    }
}
fn wait(reg:u32,mask:u32,value:u32)->bool {
    for _ in 0..WAIT_LIMIT {if read(reg)&mask==value{return true;}core::hint::spin_loop();}
    false
}
fn flush(mask:u32)->bool {
    if !wait(GRSTCTL,AHB_IDLE,AHB_IDLE){return false;}
    // TXFNUM=0 selects EP0; 0x10 selects all TX FIFOs.
    write(GRSTCTL,mask);
    wait(GRSTCTL,mask&(RX_FLUSH|TX_FLUSH),0)
}
fn arm_out(s:&State,n:usize)->bool {
    let Some(c)=s.outs[n] else{return false;};
    let ctl=epreg(OUT_CTL,n);
    if read(ctl)&STALL!=0{return false;}
    write(epreg(OUT_SIZE,n),(if n==0{3<<29}else{0})|PKTCNT|u32::from(c.mps));
    modify(ctl,0,EPENA|CNAK);
    true
}
fn cancel_in(s:&mut State)->bool {
    modify(IN_CTL,0,SNAK);
    if read(IN_SIZE)&PKTCNT!=0 || s.in_pending&1!=0 {
        if !flush(TX_FLUSH){s.fail(ControllerFault::FifoTimeout);return false;}
    }
    write(IN_SIZE,0);write(IN_INT,XFRC);
    s.in_pending&=!1;s.in_complete&=!1;true
}
fn rx_words(s:&State)->u32{
    RX_BASE+16*s.outs[1..].iter().filter(|v|v.is_some()).count() as u32
}
fn reset_endpoints(s:&mut State) {
    s.clear_transfer();
    modify(DCFG,0x7f<<4,0);
    write(DAINTMSK,0);
    // Reset is called after core reset or host bus reset, when previous
    // transactions are invalid. Keep unused endpoints untouched.
    for n in 0..ENDPOINT_COUNT {
        if s.ins[n].is_some(){modify(epreg(IN_CTL,n),0,SNAK);}
        if s.outs[n].is_some(){modify(epreg(OUT_CTL,n),0,SNAK);}
    }
    if !flush(RX_FLUSH|TX_FLUSH|(0x10<<6)){s.fail(ControllerFault::FifoTimeout);return;}
    let rx=rx_words(s);
    write(GRXFSIZ,rx);
    let mut top=rx;
    let mut mask=0;
    for n in 0..ENDPOINT_COUNT {
        if let Some(c)=s.ins[n]{
            if top+TX_WORDS>PHYSICAL_FIFO_WORDS as u32{s.fail(ControllerFault::FifoTimeout);return;}
            write(txsize(n),(TX_WORDS<<16)|top);top+=TX_WORDS;
            write(epreg(IN_INT,n),0xff);
            write(epreg(IN_SIZE,n),0);
            write(epreg(IN_CTL,n),c.ctl(n)|SNAK|((n as u32)<<22));
            mask|=1<<n;
        }
        if let Some(c)=s.outs[n]{
            write(epreg(OUT_INT,n),0xff);
            write(epreg(OUT_CTL,n),c.ctl(n)|SNAK);
            arm_out(s,n);
        }
    }
    write(DIEPMSK,XFRC);write(DOEPMSK,0);write(DAINTMSK,mask);
}
fn receive(s:&mut State) {
    for _ in 0..FIFO_DRAIN_LIMIT {
        if read(GINTSTS)&RXFLVL==0{break;}
        let peek=read(GRXSTSR);
        let status=(peek>>17)&15;
        let n=(peek&15) as usize;
        if status==2 && n<ENDPOINT_COUNT && s.packets[n].present(){break;}
        let word=read(GRXSTSP);
        let n=(word&15) as usize;
        let len=((word>>4)&0x7ff) as usize;
        let status=(word>>17)&15;
        if status==1 {continue;} // global OUT NAK effective
        if n>=ENDPOINT_COUNT || s.outs[n].is_none(){
            if matches!(status,2|6){for _ in (0..len).step_by(4){let _=read(FIFO0);}}
            s.fail(ControllerFault::UnexpectedPacket);return;
        }
        let bit=1u16<<n;
        match status {
            2|6=>{
                let mut bytes=[0u8;64];
                for i in (0..len).step_by(4){
                    let w=read(FIFO0).to_le_bytes();let count=(len-i).min(4);
                    if i+count<=64{bytes[i..i+count].copy_from_slice(&w[..count]);}
                }
                if len>usize::from(s.outs[n].unwrap().mps) || (status==6&&(n!=0||len!=8)){
                    s.fail(ControllerFault::UnexpectedPacket);return;
                }
                if status==6 {
                    if !cancel_in(s){return;}
                    modify(IN_CTL,STALL,0);modify(OUT_CTL,STALL,0);
                    s.packets[0].clear();s.setup_complete=false;s.out_rearm&=!1;
                    s.packets[0].store(Kind::Setup,&bytes[..len]);
                }else{s.packets[n].store(Kind::Out,&bytes[..len]);}
            }
            3=>{s.out_rearm|=bit;write(epreg(OUT_INT,n),XFRC);}
            4 if n==0=>{s.setup_complete=true;s.out_rearm|=1;write(OUT_INT,1<<3);}
            _=>{if len!=0{for _ in (0..len).step_by(4){let _=read(FIFO0);}s.fail(ControllerFault::UnexpectedPacket);return;}}
        }
    }
    for n in 0..ENDPOINT_COUNT{
        let bit=1u16<<n;
        if s.out_rearm&bit!=0&&!s.packets[n].present()&&arm_out(s,n){s.out_rearm&=!bit;}
    }
}
fn direction_ok(s:&State,n:usize,dir:UsbDirection)->bool{
    if n>=ENDPOINT_COUNT{return false;}
    let kind=(s.directions>>(2*n))&3;
    match dir{UsbDirection::In=>n<=s.max_in&&(kind==0||kind==1),UsbDirection::Out=>kind==0||kind==2}
}
impl UsbBus for N0120Bus {
    fn alloc_ep(&mut self,dir:UsbDirection,addr:Option<EndpointAddress>,ty:EndpointType,mps:u16,_interval:u8)->Result<EndpointAddress>{
        // Isochronous scheduling and >64-byte packets are intentionally
        // unsupported until qualified. Nonzero control endpoints likewise.
        if !matches!(ty,EndpointType::Control|EndpointType::Bulk|EndpointType::Interrupt){return Err(UsbError::Unsupported);}
        if !matches!(mps,8|16|32|64)&&ty!=EndpointType::Interrupt{return Err(UsbError::Unsupported);}
        if mps==0||mps>64{return Err(UsbError::Unsupported);}
        let s=self.state.get_mut();
        let available=|n:usize|direction_ok(s,n,dir)&&(n==0)==(ty==EndpointType::Control)
            && if dir==UsbDirection::In{s.ins[n].is_none()}else{s.outs[n].is_none()};
        let n=if let Some(a)=addr{
            if a.direction()!=dir||!available(a.index()){return Err(UsbError::InvalidEndpoint);}
            a.index()
        }else{(0..ENDPOINT_COUNT).find(|&n|available(n)).ok_or(UsbError::EndpointOverflow)?};
        let c=Some(Config{mps,ty});
        if dir==UsbDirection::In{s.ins[n]=c;}else{s.outs[n]=c;}
        Ok(EndpointAddress::from_parts(n,dir))
    }
    fn enable(&mut self){
        let s=self.state.get_mut();
        modify(GAHBCFG,1|(1<<5),0);
        modify(DCTL,0,2);
        write(PCGCCTL,0);
        // Internal FS PHY, device mode. Reuse Epsilon's peripheral clock.
        modify(GUSBCFG,(1<<29)|(1<<8)|(1<<4), (1<<30)|(1<<6));
        if !wait(GRSTCTL,AHB_IDLE,AHB_IDLE){s.fail(ControllerFault::ClockOrResetTimeout);return;}
        write(GRSTCTL,CORE_RESET);
        if !wait(GRSTCTL,CORE_RESET,0){s.fail(ControllerFault::ClockOrResetTimeout);return;}
        modify(GAHBCFG,1|(1<<5),0);
        modify(GCCFG,0,1<<16);
        write(PCGCCTL,0);
        modify(GUSBCFG,15<<10,s.trdt<<10);
        modify(DCTL,0,2);
        modify(DCFG,3|(3<<11)|(0x7f<<4),3);
        reset_endpoints(s);
        if s.fault!=ControllerFault::None{return;}
        write(GINTSTS,USBRST|ENUMDNE|SUSPEND|WAKE);
        write(GINTMSK,EVENTS&!OEPINT);
        modify(DCTL,2,0);
    }
    fn reset(&self){self.with(|s|{if s.fault==ControllerFault::None {reset_endpoints(s);}});}
    fn set_device_address(&self,addr:u8){self.with(|s|{if s.fault==ControllerFault::None{modify(DCFG,0x7f<<4,(u32::from(addr)&0x7f)<<4);}});}
    fn write(&self,ep:EndpointAddress,buf:&[u8])->Result<usize>{
        self.with(|s|{
            if s.fault!=ControllerFault::None||s.reconnect_at.is_some(){return Err(UsbError::InvalidState);}
            if !ep.is_in()||!Self::endpoint_valid(s,ep){return Err(UsbError::InvalidEndpoint);}
            let n=ep.index();let bit=1u16<<n;
            if buf.len()>usize::from(s.ins[n].unwrap().mps){return Err(UsbError::BufferOverflow);}
            if s.in_pending&bit!=0 || read(epreg(IN_SIZE,n))&pktmask(n)!=0{return Err(UsbError::WouldBlock);}
            if read(epreg(IN_CTL,n))&STALL!=0{return Err(UsbError::WouldBlock);}
            if buf.len().div_ceil(4)>((read(epreg(IN_FREE,n))&0xffff) as usize){return Err(UsbError::WouldBlock);}
            write(epreg(IN_INT,n),XFRC);
            write(epreg(IN_SIZE,n),PKTCNT|buf.len() as u32);
            s.in_pending|=bit;
            modify(epreg(IN_CTL,n),0,EPENA|CNAK);
            for chunk in buf.chunks(4){let mut w=[0u8;4];w[..chunk.len()].copy_from_slice(chunk);write(fifo(n),u32::from_le_bytes(w));}
            Ok(buf.len())
        })
    }
    fn read(&self,ep:EndpointAddress,buf:&mut [u8])->Result<usize>{
        self.with(|s|{
            if s.fault!=ControllerFault::None{return Err(UsbError::InvalidState);}
            if !ep.is_out()||!Self::endpoint_valid(s,ep){return Err(UsbError::InvalidEndpoint);}
            let n=ep.index();let bit=1u16<<n;let len=s.packets[n].take(buf)?;
            if s.out_rearm&bit!=0&&arm_out(s,n){s.out_rearm&=!bit;}
            Ok(len)
        })
    }
    fn set_stalled(&self,ep:EndpointAddress,stalled:bool){
        self.with(|s|{
            if s.fault!=ControllerFault::None||!Self::endpoint_valid(s,ep){return;}
            let n=ep.index();let bit=1u16<<n;let reg=epreg(if ep.is_in(){IN_CTL}else{OUT_CTL},n);
            modify(reg,STALL,if stalled{STALL}else if n!=0{DATA0}else{0});
            if !stalled && ep.is_out() && !s.packets[n].present() && s.out_rearm&bit!=0&&arm_out(s,n){s.out_rearm&=!bit;}
        })
    }
    fn is_stalled(&self,ep:EndpointAddress)->bool{
        self.with(|s|!Self::endpoint_valid(s,ep)||read(epreg(if ep.is_in(){IN_CTL}else{OUT_CTL},ep.index()))&STALL!=0)
    }
    fn suspend(&self){self.with(|s|{if s.suspended_at.is_none(){s.suspended_at=Some(uptime_ms());s.remote_signaled=false;}});}
    fn resume(&self){self.with(|s|{s.suspended_at=None;s.remote_signaled=false;modify(DCTL,1,0);});}
    /// Schedule a real detach for at least 100 ms. Continued polling is
    /// required to reconnect; the host will then reset and enumerate.
    fn force_reset(&self)->Result<()> {
        self.with(|s|{
            if s.fault!=ControllerFault::None{return Err(UsbError::InvalidState);}
            if s.reconnect_at.is_some(){return Err(UsbError::WouldBlock);}
            modify(DCTL,1,2);s.clear_transfer();s.suspended_at=None;s.remote_signaled=false;
            s.reconnect_at=Some(uptime_ms());Ok(())
        })
    }
    fn poll(&self)->PollResult{
        self.with(|s|{
            if s.fault!=ControllerFault::None{return PollResult::None;}
            if let Some(start)=s.reconnect_at{
                if uptime_ms().wrapping_sub(start)<100{return PollResult::None;}
                reset_endpoints(s);s.reconnect_at=None;
                if s.fault!=ControllerFault::None{return PollResult::None;}
                write(GINTSTS,USBRST|ENUMDNE|SUSPEND|WAKE);
                modify(DCTL,2,0);return PollResult::None;
            }
            let events=read(GINTSTS);
            if events&USBRST!=0{
                write(GINTSTS,USBRST);
                s.clear_transfer();s.suspended_at=None;s.remote_signaled=false;
                // Let usb-device reset its state after speed enumeration.
                modify(DCFG,0x7f<<4,0);
                if !flush(RX_FLUSH|TX_FLUSH|(0x10<<6)){s.fail(ControllerFault::FifoTimeout);return PollResult::None;}
                for n in 0..ENDPOINT_COUNT{if s.ins[n].is_some(){write(epreg(IN_INT,n),0xff);}if s.outs[n].is_some(){write(epreg(OUT_INT,n),0xff);}}
            }
            if events&ENUMDNE!=0{
                write(GINTSTS,ENUMDNE);
                if (read(DSTS)>>1)&3!=3 && (read(DSTS)>>1)&3!=1{s.fail(ControllerFault::UnexpectedSpeed);return PollResult::None;}
                modify(GUSBCFG,15<<10,s.trdt<<10);
                return PollResult::Reset;
            }
            if events&WAKE!=0 || (s.suspended_at.is_some()&&read(DSTS)&1==0){write(GINTSTS,WAKE);s.suspended_at=None;s.remote_signaled=false;return PollResult::Resume;}
            // Drain queued OUT/SETUP statuses before interpreting IN completion.
            receive(s);
            if s.fault!=ControllerFault::None{return PollResult::None;}
            let mut out=0u16;
            for n in 0..ENDPOINT_COUNT{
                let bit=1u16<<n;
                if s.ins[n].is_some()&&read(epreg(IN_INT,n))&XFRC!=0{
                    write(epreg(IN_INT,n),XFRC);
                    if s.in_pending&bit!=0{s.in_pending&=!bit;s.in_complete|=bit;}
                }
                if s.packets[n].kind()==Some(Kind::Out){out|=bit;}
            }
            let setup=s.packets[0].kind()==Some(Kind::Setup)&&s.setup_complete;
            if setup{s.in_complete&=!1;}
            let complete=core::mem::take(&mut s.in_complete);
            if setup||out!=0||complete!=0{
                return PollResult::Data{ep_setup:setup as u16,ep_out:out,ep_in_complete:complete};
            }
            if events&SUSPEND!=0{write(GINTSTS,SUSPEND);s.suspended_at=Some(uptime_ms());s.remote_signaled=false;return PollResult::Suspend;}
            PollResult::None
        })
    }
    // DWC2 address register is programmed before status IN, per hardware
    // behavior and the previous qualified controller backend.
    const QUIRK_SET_ADDRESS_BEFORE_STATUS:bool=true;
}
