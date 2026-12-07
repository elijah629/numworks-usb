//! N0120-specific, polled DWC2 endpoint-zero controller.
//! Standard requests, descriptors and transfer state are owned by usb-device.
//! Hardware sequences based on the DWC2 register interface and observed
//! N0120 configuration; see docs/driver.md.
use core::{cell::UnsafeCell, sync::atomic::{AtomicBool, Ordering}};
use usb_device::{bus::{PollResult, UsbBus, UsbBusAllocator}, endpoint::{EndpointAddress, EndpointType}, UsbDirection, UsbError, Result};
use crate::{model::*, peripheral::{read, write, modify}, packet::{Packet, Kind}};

const GOTGCTL:u32=0x000;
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
const RX_WORDS:u32=128; // same RX size as the stock Epsilon EP0 design
const TX_WORDS:u32=16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ControllerFault { None=0, ClockOrResetTimeout=1, FifoTimeout=2, UnexpectedSpeed=3, UnexpectedPacket=4 }

struct State {
    packet:Packet,
    in_pending:bool,
    in_complete:bool,
    setup_complete:bool,
    out_rearm:bool,
    fault:ControllerFault,
    in_alloc:bool,
    out_alloc:bool,
    trdt:u32,
}
impl State {
    const fn new(trdt:u32)->Self {
        Self {packet:Packet::new(),in_pending:false,in_complete:false,setup_complete:false,out_rearm:false,
            fault:ControllerFault::None,in_alloc:false,out_alloc:false,trdt}
    }
    fn clear_transfer(&mut self) {
        self.packet.clear();
        self.in_pending=false; self.in_complete=false;
        self.setup_complete=false; self.out_rearm=false;
    }
    fn fail(&mut self,fault:ControllerFault) {
        self.fault=fault;
        self.clear_transfer();
        modify(DCTL,0,2);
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
    pub(crate) fn new(trdt:u32)->UsbBusAllocator<Self> {
        UsbBusAllocator::new(Self {locked:AtomicBool::new(false),state:UnsafeCell::new(State::new(trdt))})
    }
    fn with<R>(&self,f:impl FnOnce(&mut State)->R)->R {
        assert!(self.locked.compare_exchange(false,true,Ordering::Acquire,Ordering::Relaxed).is_ok(),
            "reentrant USB controller access");
        let _guard=Unlock(&self.locked);
        // SAFETY: exclusive access until guard drops; no reference escapes.
        f(unsafe{&mut *self.state.get()})
    }
    pub fn endpoint_guards_intact(&self)->bool {self.with(|s|s.packet.guards_intact())}
    pub fn fault(&self)->ControllerFault {self.with(|s|s.fault)}
    fn endpoint_valid(s:&State,ep:EndpointAddress)->bool {
        ep.index()==0 && if ep.is_in(){s.in_alloc}else{s.out_alloc}
    }
}
fn wait(reg:u32,mask:u32,value:u32)->bool {
    for _ in 0..WAIT_LIMIT {if read(reg)&mask==value{return true;}core::hint::spin_loop();}
    false
}
fn flush(mask:u32)->bool {
    if !wait(GRSTCTL,AHB_IDLE,AHB_IDLE){return false;}
    // TXFNUM=0 selects the only allocated TX FIFO.
    write(GRSTCTL,mask);
    wait(GRSTCTL,mask,0)
}
fn arm_out() {
    // Single OUT packet; SETUP reception is always armed. Only reprogram
    // after packet completion, not while a transfer is still active.
    write(OUT_SIZE,(3<<29)|PKTCNT|64);
    modify(OUT_CTL,STALL,EPENA|CNAK);
}
fn cancel_in(s:&mut State)->bool {
    modify(IN_CTL,0,SNAK);
    if read(IN_SIZE)&PKTCNT!=0 || s.in_pending {
        if !flush(TX_FLUSH){s.fail(ControllerFault::FifoTimeout);return false;}
    }
    write(IN_SIZE,0);
    write(IN_INT,XFRC);
    s.in_pending=false;s.in_complete=false;
    true
}
fn reset_endpoints(s:&mut State) {
    s.clear_transfer();
    modify(DCFG,0x7f<<4,0);
    write(DAINTMSK,0);
    modify(IN_CTL,0,SNAK);
    modify(OUT_CTL,0,SNAK);
    if !flush(RX_FLUSH|TX_FLUSH){s.fail(ControllerFault::FifoTimeout);return;}
    write(GRXFSIZ,RX_WORDS);
    write(GNPTXFSIZ,(TX_WORDS<<16)|RX_WORDS);
    write(IN_INT,0xff);
    write(OUT_INT,0xff);
    write(IN_SIZE,0);
    write(IN_CTL,SNAK);
    write(OUT_CTL,0);
    arm_out();
    write(DIEPMSK,XFRC);
    // OUT completion is handled via RX status FIFO; no OUT IRQ required.
    write(DOEPMSK,0);
    write(DAINTMSK,1);
}
fn receive(s:&mut State) {
    for _ in 0..FIFO_DRAIN_LIMIT {
        if read(GINTSTS)&RXFLVL==0{break;}
        let peek=read(GRXSTSR);
        let status=(peek>>17)&15;
        // Preserve an unread data packet until usb-device consumes it.
        // A newer SETUP supersedes an older transaction.
        if status==2 && s.packet.present(){break;}
        let word=read(GRXSTSP);
        let endpoint=word&15;
        let len=((word>>4)&0x7ff) as usize;
        let status=(word>>17)&15;
        match status {
            2|6=>{
                let mut bytes=[0u8;64];
                for i in (0..len).step_by(4){
                    let w=read(FIFO0).to_le_bytes();
                    let n=(len-i).min(4);
                    if i+n<=bytes.len(){bytes[i..i+n].copy_from_slice(&w[..n]);}
                }
                if endpoint!=0 || len>64 || (status==6 && len!=8) {
                    s.fail(ControllerFault::UnexpectedPacket);return;
                }
                if status==6 {
                    // SETUP aborts the previous control transaction. Discard
                    // old IN completion before reporting the new request.
                    if !cancel_in(s){return;}
                    modify(IN_CTL,STALL,0);
                    s.packet.clear();
                    s.setup_complete=false;
                    s.out_rearm=false;
                    s.packet.store(Kind::Setup,&bytes[..len]);
                } else {
                    s.packet.store(Kind::Out,&bytes[..len]);
                }
            }
            3=>{s.out_rearm=true;write(OUT_INT,XFRC);}
            4=>{s.setup_complete=true;s.out_rearm=true;write(OUT_INT,1<<3);}
            1=>{} // global OUT NAK effective
            _=>{if len!=0 {for _ in (0..len).step_by(4){let _=read(FIFO0);}s.fail(ControllerFault::UnexpectedPacket);return;}}
        }
    }
    // If usb-device consumed the packet before its completion status
    // arrived, re-arm now. Otherwise read() performs the re-arm.
    if s.out_rearm && !s.packet.present(){arm_out();s.out_rearm=false;}
}

impl UsbBus for N0120Bus {
    fn alloc_ep(&mut self,dir:UsbDirection,addr:Option<EndpointAddress>,ty:EndpointType,mps:u16,_interval:u8)->Result<EndpointAddress>{
        if ty!=EndpointType::Control{return Err(UsbError::EndpointOverflow);}
        if mps!=64{return Err(UsbError::Unsupported);}
        let ep=EndpointAddress::from_parts(0,dir);
        if addr.is_some_and(|a|a!=ep){return Err(UsbError::InvalidEndpoint);}
        let s=self.state.get_mut();
        let allocated=if dir==UsbDirection::In{&mut s.in_alloc}else{&mut s.out_alloc};
        if *allocated{return Err(UsbError::InvalidEndpoint);}
        *allocated=true;Ok(ep)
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
            if s.fault!=ControllerFault::None{return Err(UsbError::InvalidState);}
            if !ep.is_in()||!Self::endpoint_valid(s,ep){return Err(UsbError::InvalidEndpoint);}
            if buf.len()>64{return Err(UsbError::BufferOverflow);}
            if s.in_pending || read(IN_SIZE)&PKTCNT!=0{return Err(UsbError::WouldBlock);}
            if buf.len().div_ceil(4)>((read(IN_FREE)&0xffff) as usize){return Err(UsbError::WouldBlock);}
            write(IN_INT,XFRC);
            write(IN_SIZE,PKTCNT|buf.len() as u32);
            s.in_pending=true;
            modify(IN_CTL,STALL,EPENA|CNAK);
            for chunk in buf.chunks(4){let mut w=[0u8;4];w[..chunk.len()].copy_from_slice(chunk);write(FIFO0,u32::from_le_bytes(w));}
            Ok(buf.len())
        })
    }
    fn read(&self,ep:EndpointAddress,buf:&mut [u8])->Result<usize>{
        self.with(|s|{
            if s.fault!=ControllerFault::None{return Err(UsbError::InvalidState);}
            if !ep.is_out()||!Self::endpoint_valid(s,ep){return Err(UsbError::InvalidEndpoint);}
            let n=s.packet.take(buf)?;
            if s.out_rearm{arm_out();s.out_rearm=false;}
            Ok(n)
        })
    }
    fn set_stalled(&self,ep:EndpointAddress,stalled:bool){
        self.with(|s|{
            if s.fault!=ControllerFault::None||!Self::endpoint_valid(s,ep){return;}
            let reg=if ep.is_in(){IN_CTL}else{OUT_CTL};
            modify(reg,STALL,if stalled{STALL}else{0});
            if !stalled && ep.is_out() && !s.packet.present() && s.out_rearm{arm_out();s.out_rearm=false;}
        })
    }
    fn is_stalled(&self,ep:EndpointAddress)->bool{
        self.with(|s|!Self::endpoint_valid(s,ep)||read(if ep.is_in(){IN_CTL}else{OUT_CTL})&STALL!=0)
    }
    fn suspend(&self){} // No clock gating in unprivileged NWA.
    fn resume(&self){}
    fn poll(&self)->PollResult{
        self.with(|s|{
            if s.fault!=ControllerFault::None{return PollResult::None;}
            let events=read(GINTSTS);
            if events&USBRST!=0{
                write(GINTSTS,USBRST);
                s.clear_transfer();
                // Let usb-device reset its state after speed enumeration.
                modify(DCFG,0x7f<<4,0);
                if !flush(RX_FLUSH|TX_FLUSH){s.fail(ControllerFault::FifoTimeout);return PollResult::None;}
                write(IN_INT,0xff);write(OUT_INT,0xff);
            }
            if events&ENUMDNE!=0{
                write(GINTSTS,ENUMDNE);
                if (read(DSTS)>>1)&3!=3 && (read(DSTS)>>1)&3!=1{s.fail(ControllerFault::UnexpectedSpeed);return PollResult::None;}
                modify(GUSBCFG,15<<10,s.trdt<<10);
                return PollResult::Reset;
            }
            if events&WAKE!=0{write(GINTSTS,WAKE);return PollResult::Resume;}
            // Drain queued OUT/SETUP statuses before interpreting IN completion.
            receive(s);
            if s.fault!=ControllerFault::None{return PollResult::None;}
            if read(IN_INT)&XFRC!=0{
                write(IN_INT,XFRC);
                if s.in_pending{s.in_pending=false;s.in_complete=true;}
            }
            let setup=s.packet.kind()==Some(Kind::Setup)&&s.setup_complete;
            let out=s.packet.kind()==Some(Kind::Out);
            if setup {s.in_complete=false;}
            let complete=core::mem::take(&mut s.in_complete);
            if setup||out||complete{
                return PollResult::Data{ep_setup:setup as u16,ep_out:out as u16,ep_in_complete:complete as u16};
            }
            if events&SUSPEND!=0{write(GINTSTS,SUSPEND);return PollResult::Suspend;}
            PollResult::None
        })
    }
    // DWC2 address register is programmed before status IN, per hardware
    // behavior and the previous qualified controller backend.
    const QUIRK_SET_ADDRESS_BEFORE_STATUS:bool=true;
}
