//! N0120-specific, polled DWC2 device controller.
//! Standard requests, descriptors and transfer state are owned by usb-device.
//! Hardware sequences based on the DWC2 register interface and observed
//! N0120 configuration; see docs/driver.md.
use core::{cell::UnsafeCell, sync::atomic::{AtomicU32, Ordering}};
use usb_device::{bus::{PollResult, UsbBus, UsbBusAllocator}, endpoint::{EndpointAddress, EndpointType}, UsbDirection, UsbError, Result};
use crate::{model::*, peripheral::{read, write, modify, uptime_ms}, packet::Kind, rx_bank::{Bank,MAX_PACKET}, fifo_plan};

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
const ISO_EVENTS:u32=ISO_IN_MISS|ISO_OUT_MISS;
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
const ISO_IN_MISS:u32=1<<20;
const ISO_OUT_MISS:u32=1<<21;
const GLOBAL_OUT_NAK:u32=1<<7;
const SET_GLOBAL_OUT_NAK:u32=1<<9;
const CLEAR_GLOBAL_OUT_NAK:u32=1<<10;
const EPDIS:u32=1<<30;
const EPDISD:u32=1<<1;
const ODD_FRAME:u32=1<<29;
const FRAME_SELECT:u32=DATA0|ODD_FRAME;
fn next_frame_flag()->u32{if read(DSTS)&(1<<8)==0{ODD_FRAME}else{DATA0}}
const ACTIVE:u32=1<<15;
const DATA0:u32=1<<28;
fn epreg(base:u32,n:usize)->u32{base+0x20*n as u32}
fn fifo(n:usize)->u32{FIFO0+0x1000*n as u32}
fn txsize(n:usize)->u32{if n==0{GNPTXFSIZ}else{0x100+4*n as u32}}
fn pktmask(n:usize)->u32{if n==0{PKTCNT}else{0x3ff<<19}}
#[derive(Clone,Copy)]
struct Config{mps:u16,ty:EndpointType}
impl Config{fn iso(self)->bool{matches!(self.ty,EndpointType::Isochronous{..})}fn ctl(self,n:usize)->u32{if n==0{match self.mps{64=>0,32=>1,16=>2,_=>3}}else{ACTIVE|(if self.iso(){0}else{DATA0})|((self.ty.to_bm_attributes() as u32&3)<<18)|u32::from(self.mps)}}}


#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ControllerFault { None=0, ClockOrResetTimeout=1, FifoTimeout=2, UnexpectedSpeed=3, UnexpectedPacket=4 }

/// Optional one-shot foreground trace for first initialization. The hook
/// must not access USB, sleep, or reenter the bus.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum ControllerInitStage { MaskInterrupts, SelectPhy, WaitAhb, CoreReset, RestorePhy, DeviceConfig, EndpointSetup, Connect, Ready }
struct State {
    packets:Bank,
    iso_in_missed:u32,
    iso_out_missed:u32,
    iso_out_disable:u16,
    iso_disable_started:Option<u32>,
    in_pending:u16,
    in_complete:u16,
    setup_complete:bool,
    control_in:bool,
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
    configured:bool,
    attached:bool,
    fifo_total:u32,
    init_trace:Option<fn(ControllerInitStage)>,
}
impl State {
    fn new(trdt:u32,directions:u32,max_in:usize)->Self {
        Self {packets:Bank::new(),iso_in_missed:0,iso_out_missed:0,iso_out_disable:0,iso_disable_started:None,in_pending:0,in_complete:0,setup_complete:false,control_in:false,out_rearm:0,
            fault:ControllerFault::None,ins:[None;ENDPOINT_COUNT],outs:[None;ENDPOINT_COUNT],directions,max_in,trdt,reconnect_at:None,suspended_at:None,remote_signaled:false,configured:false,attached:false,fifo_total:0,init_trace:None}
    }
    fn clear_transfer(&mut self) {
        self.packets.clear_all();self.iso_out_disable=0;self.iso_disable_started=None;
        self.in_pending=0; self.in_complete=0;
        self.setup_complete=false; self.control_in=false; self.out_rearm=0;
    }
    fn fail(&mut self,fault:ControllerFault) {
        self.fault=fault;self.attached=false;
        self.reconnect_at=None;self.suspended_at=None;self.remote_signaled=false;
        self.clear_transfer();
        modify(DCTL,1,2);
        write(GINTMSK,0);
        modify(GAHBCFG,1,0);
    }
}

/// The only hardware backend. Creation is restricted to a preflighted session.
/// Foreground-only bus. The guard detects reentry, not inter-thread access.
#[repr(C)]
pub struct N0120Bus { locked:AtomicU32, state:UnsafeCell<State>, _not_send:core::marker::PhantomData<*mut ()> }
// SAFETY: usb-device requires Sync. The unsafe Session construction and
// with_bus contract require exactly one foreground execution context and
// prohibit sharing endpoint/bus references with interrupt handlers or other
// contexts. No safe independent constructor exists. The reentry guard is
// NOT a cross-thread mutex and must never be used as one.
unsafe impl Sync for N0120Bus {}
struct Unlock<'a>(&'a AtomicU32);
impl Drop for Unlock<'_> { fn drop(&mut self){core::sync::atomic::compiler_fence(Ordering::Release);self.0.store(0,Ordering::Relaxed);} }
impl N0120Bus {
    pub(crate) fn new(trdt:u32,directions:u32,max_in:usize,trace:Option<fn(ControllerInitStage)>)->UsbBusAllocator<Self> {
        let mut state=State::new(trdt,directions,max_in);state.init_trace=trace;
        UsbBusAllocator::new(Self {locked:AtomicU32::new(0),state:UnsafeCell::new(state),_not_send:core::marker::PhantomData})
    }
    fn with<R>(&self,f:impl FnOnce(&mut State)->R)->R {
        // NWA user SRAM's exclusive-access behavior is not qualified.
        // A load/store guard is sufficient under the mandatory single-context
        // session contract. Avoid LDREX/STREX entirely; no IRQ invokes USB.
        assert_eq!(self.locked.load(Ordering::Relaxed),0,"reentrant USB controller access");
        self.locked.store(1,Ordering::Relaxed);
        core::sync::atomic::compiler_fence(Ordering::Acquire);
        let _guard=Unlock(&self.locked);
        // SAFETY: exclusive access until guard drops; no reference escapes.
        f(unsafe{&mut *self.state.get()})
    }
    pub fn endpoint_guards_intact(&self)->bool {self.with(|s|s.packets.guards_intact())}
    pub fn fifo_words_used(&self)->u32{self.with(|s|s.fifo_total)}
    pub(crate) fn sync_configuration(&self,configured:bool){
        self.with(|s|{
            if s.fault!=ControllerFault::None||s.reconnect_at.is_some()||s.configured==configured{return;}
            s.configured=configured;
            if configured{
                for n in 1..ENDPOINT_COUNT{if s.outs[n].is_some(){let _=arm_out(s,n);}}
            }else{deconfigure_nonzero(s);}
        });
    }
    pub fn isochronous_misses(&self)->(u32,u32){self.with(|s|(s.iso_in_missed,s.iso_out_missed))}
    pub(crate) fn pending_events(&self)->bool{self.with(|s|s.fault==ControllerFault::None&&s.attached&&s.reconnect_at.is_none()&&(read(GINTSTS)&((EVENTS&!OEPINT)|if cfg!(feature="experimental-isochronous"){ISO_EVENTS}else{0})!=0||s.iso_disable_started.is_some()))}
    pub fn fault(&self)->ControllerFault {self.with(|s|s.fault)}
    /// Device-level wakeup eligibility is checked by the public wrapper.
    pub(crate) fn signal_remote_wakeup(&self)->Result<()> {
        self.with(|s|{
            if s.fault!=ControllerFault::None||s.reconnect_at.is_some()||s.remote_signaled||read(DSTS)&1==0{return Err(UsbError::InvalidState);}
            let since=s.suspended_at.ok_or(UsbError::InvalidState)?;
            if uptime_ms().wrapping_sub(since)<6{return Err(UsbError::WouldBlock);}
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
    if n!=0&&!s.configured{return false;}
    let Some(c)=s.outs[n] else{return false;};
    let ctl=epreg(OUT_CTL,n);
    if read(ctl)&STALL!=0{return false;}
    write(epreg(OUT_SIZE,n),(if n==0{3<<29}else{0})|PKTCNT|u32::from(c.mps));
    if c.iso(){modify(ctl,FRAME_SELECT,EPENA|CNAK|next_frame_flag());}else{modify(ctl,0,EPENA|CNAK);}
    true
}
// A new SETUP aborts the old control transfer. On this DWC2, an
// armed EP0 IN transaction can remain enabled after an early OUT status
// stage (including usb-device's speculative terminating ZLP). Flushing
// its FIFO alone does not retire the transaction. NAK, disable, flush,
// and clear its completion before handing the new request to usb-device.
fn cancel_in(s:&mut State)->bool {
    let active=read(IN_CTL)&EPENA!=0;
    let queued=read(IN_SIZE)&PKTCNT!=0||s.in_pending&1!=0;
    if active||queued{
        modify(IN_CTL,0,SNAK);
        if active && read(IN_CTL)&EPENA!=0{
            // Wait until either the endpoint is NAK-effective or the
            // previous transaction has completed on its own.
            let mut ready=false;
            for _ in 0..WAIT_LIMIT{
                if read(IN_CTL)&EPENA==0||read(IN_INT)&(1<<6)!=0{ready=true;break;}
                core::hint::spin_loop();
            }
            if !ready{s.fail(ControllerFault::FifoTimeout);return false;}
            if read(IN_CTL)&EPENA!=0{
                write(IN_INT,EPDISD);
                modify(IN_CTL,0,EPDIS|SNAK);
                let mut disabled=false;
                for _ in 0..WAIT_LIMIT{
                    if read(IN_CTL)&EPENA==0||read(IN_INT)&EPDISD!=0{disabled=true;break;}
                    core::hint::spin_loop();
                }
                if !disabled{s.fail(ControllerFault::FifoTimeout);return false;}
            }
        }
        if !flush(TX_FLUSH){s.fail(ControllerFault::FifoTimeout);return false;}
    }
    write(IN_SIZE,0);write(IN_INT,XFRC|EPDISD|(1<<6));
    s.in_pending&=!1;s.in_complete&=!1;true
}
fn layout(s:&State)->Option<fifo_plan::FifoPlan>{fifo_plan::plan(s.ins.map(|c|c.map_or(0,|c|c.mps)),s.outs.map(|c|c.map_or(0,|c|c.mps)))}
// Stop an IN endpoint before reusing its dedicated FIFO. Do not wait
// forever for a core whose clock is no longer available.
fn disable_in(n:usize)->bool{
    let ctl=epreg(IN_CTL,n);let intr=epreg(IN_INT,n);
    if read(ctl)&EPENA!=0{
        modify(ctl,0,SNAK);
        if !wait(intr,1<<6,1<<6){return false;}
        write(intr,EPDISD);modify(ctl,0,EPDIS|SNAK);
        if !wait(intr,EPDISD,EPDISD){return false;}
    }
    write(intr,0xff);
    flush(TX_FLUSH|((n as u32)<<6))
}
fn deconfigure_nonzero(s:&mut State){
    // The host's SET_CONFIGURATION(0) leaves the device address intact.
    // Do not flush EP0 or reset the core while its status stage is pending.
    let mut active_out=0u16;
    for n in 1..ENDPOINT_COUNT{
        if let Some(c)=s.ins[n]{
            if !disable_in(n){s.fail(ControllerFault::FifoTimeout);return;}
            write(epreg(IN_SIZE,n),0);write(epreg(IN_CTL,n),c.ctl(n)|SNAK|((n as u32)<<22));
        }
        if s.outs[n].is_some()&&read(epreg(OUT_CTL,n))&EPENA!=0{active_out|=1<<n;}
        s.packets.clear(n);
    }
    if active_out!=0{
        modify(DCTL,0,SET_GLOBAL_OUT_NAK);
        let mut ready=false;
        for _ in 0..WAIT_LIMIT{
            if read(GINTSTS)&GLOBAL_OUT_NAK!=0{ready=true;break;}
            // Drain receive statuses, including global OUT NAK, while
            // holding the bus lock. Nonzero buffers are discarded below.
            receive(s);
            for n in 1..ENDPOINT_COUNT{s.packets.clear(n);}
            if s.fault!=ControllerFault::None{break;}
        }
        if !ready{modify(DCTL,0,CLEAR_GLOBAL_OUT_NAK);s.fail(ControllerFault::FifoTimeout);return;}
        for n in 1..ENDPOINT_COUNT{
            if active_out&(1<<n)==0{continue;}
            let ctl=epreg(OUT_CTL,n);let intr=epreg(OUT_INT,n);
            if read(ctl)&EPENA!=0{
                write(intr,EPDISD);modify(ctl,0,EPDIS|SNAK);
                if !wait(intr,EPDISD,EPDISD){modify(DCTL,0,CLEAR_GLOBAL_OUT_NAK);s.fail(ControllerFault::FifoTimeout);return;}
            }
            write(intr,0xff);
        }
        modify(DCTL,0,CLEAR_GLOBAL_OUT_NAK);
    }
    for n in 1..ENDPOINT_COUNT{
        if let Some(c)=s.outs[n]{write(epreg(OUT_SIZE,n),0);write(epreg(OUT_CTL,n),c.ctl(n)|SNAK);}
        s.packets.clear(n);
    }
    s.in_pending&=1;s.in_complete&=1;s.out_rearm&=1;
    s.iso_out_disable=0;s.iso_disable_started=None;
}
/// Reset the detached controller to a quiescent baseline. Used at session
/// shutdown and before software re-enumeration; never enables DMA or IRQs.
pub(crate) fn quiesce()->bool{
    modify(DCTL,1,2);modify(GAHBCFG,1|(1<<5),0);write(GINTMSK,0);
    write(PCGCCTL,0);
    if !wait(GRSTCTL,AHB_IDLE,AHB_IDLE){return false;}
    write(GRSTCTL,CORE_RESET);
    if !wait(GRSTCTL,CORE_RESET,0){return false;}
    modify(GAHBCFG,1|(1<<5),0);modify(DCTL,1,2);write(GINTMSK,0);
    true
}
fn reset_endpoints(s:&mut State) {
    s.clear_transfer();s.configured=false;
    modify(DCFG,0x7f<<4,0);
    write(DAINTMSK,0);
    // Reset is called after core reset or host bus reset, when previous
    // transactions are invalid. Keep unused endpoints untouched.
    for n in 0..ENDPOINT_COUNT {
        if s.ins[n].is_some(){modify(epreg(IN_CTL,n),0,SNAK);}
        if s.outs[n].is_some(){modify(epreg(OUT_CTL,n),0,SNAK);}
    }
    if !flush(RX_FLUSH|TX_FLUSH|(0x10<<6)){s.fail(ControllerFault::FifoTimeout);return;}
    let Some(plan)=layout(s) else{s.fail(ControllerFault::FifoTimeout);return;};
    s.fifo_total=plan.total;
    let rx=plan.rx;
    write(GRXFSIZ,rx);
    let mut top=rx;
    let mut mask=0;
    for n in 0..ENDPOINT_COUNT {
        if let Some(c)=s.ins[n]{
            if top+plan.tx[n]>PHYSICAL_FIFO_WORDS as u32{s.fail(ControllerFault::FifoTimeout);return;}
            write(txsize(n),(plan.tx[n]<<16)|top);top+=plan.tx[n];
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
        if status==2 && n<ENDPOINT_COUNT && s.packets.present(n){
            if s.outs[n].is_some_and(Config::iso){s.packets.clear(n);s.iso_out_missed=s.iso_out_missed.saturating_add(1);}else{break;}
        }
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
                let mut bytes=[0u8;MAX_PACKET];
                for i in (0..len).step_by(4){
                    let w=read(FIFO0).to_le_bytes();let count=(len-i).min(4);
                    if i+count<=MAX_PACKET{bytes[i..i+count].copy_from_slice(&w[..count]);}
                }
                if len>usize::from(s.outs[n].unwrap().mps) || (status==6&&(n!=0||len!=8)){
                    s.fail(ControllerFault::UnexpectedPacket);return;
                }
                if status==6 {
                    if !cancel_in(s){return;}
                    modify(IN_CTL,STALL,0);modify(OUT_CTL,STALL,0);
                    s.packets.clear(0);s.setup_complete=false;s.control_in=bytes[0]&0x80!=0;s.out_rearm&=!1;
                    if s.packets.store(0,Kind::Setup,&bytes[..len]).is_err(){s.fail(ControllerFault::UnexpectedPacket);return;}
                }else{
                    // A zero-length OUT after an IN request is its status
                    // stage. Retire any speculative IN ZLP before processing
                    // another SETUP, and suppress stale IN completion.
                    if n==0&&len==0&&s.control_in{
                        if !cancel_in(s){return;}
                        s.control_in=false;
                    }
                    if s.packets.store(n,Kind::Out,&bytes[..len]).is_err(){s.fail(ControllerFault::UnexpectedPacket);return;}
                }
            }
            3=>{s.out_rearm|=bit;write(epreg(OUT_INT,n),XFRC);}
            4 if n==0=>{s.setup_complete=true;s.out_rearm|=1;write(OUT_INT,1<<3);}
            _=>{if len!=0{for _ in (0..len).step_by(4){let _=read(FIFO0);}s.fail(ControllerFault::UnexpectedPacket);return;}}
        }
    }
    for n in 0..ENDPOINT_COUNT{
        let bit=1u16<<n;
        if s.out_rearm&bit!=0&&s.iso_out_disable&bit==0&&!s.packets.present(n)&&arm_out(s,n){s.out_rearm&=!bit;}
    }
}
// Missed isochronous frames are not reported as successful IN completions.
// OUT abort requires global OUT NAK; continue polling the RX FIFO while
// waiting for that condition, then disable/rearm only affected endpoints.
fn service_iso(s:&mut State,events:u32){
    if !cfg!(feature="experimental-isochronous"){return;}
    if events&ISO_IN_MISS!=0{
        write(GINTSTS,ISO_IN_MISS);
        for n in 1..ENDPOINT_COUNT{
            let bit=1u16<<n;let ctl=epreg(IN_CTL,n);let intr=epreg(IN_INT,n);
            if s.ins[n].is_some_and(Config::iso)&&s.in_pending&bit!=0&&read(ctl)&EPENA!=0&&read(intr)&XFRC==0{
                modify(ctl,0,SNAK);
                if !wait(intr,1<<6,1<<6){s.fail(ControllerFault::FifoTimeout);return;}
                write(intr,EPDISD);modify(ctl,0,EPDIS|SNAK);
                if !wait(intr,EPDISD,EPDISD)||!flush(TX_FLUSH|((n as u32)<<6)){s.fail(ControllerFault::FifoTimeout);return;}
                write(intr,EPDISD|XFRC);write(epreg(IN_SIZE,n),0);
                s.in_pending&=!bit;s.in_complete&=!bit;s.iso_in_missed=s.iso_in_missed.saturating_add(1);
            }
        }
    }
    if events&ISO_OUT_MISS!=0{
        write(GINTSTS,ISO_OUT_MISS);
        let parity=(read(DSTS)>>8)&1;
        for n in 1..ENDPOINT_COUNT{
            if !s.outs[n].is_some_and(Config::iso){continue;}
            let ctl=read(epreg(OUT_CTL,n));
            if ctl&EPENA!=0&&(ctl>>16)&1==parity{s.iso_out_disable|=1<<n;}
        }
        if s.iso_out_disable!=0&&s.iso_disable_started.is_none(){
            s.iso_disable_started=Some(uptime_ms());modify(DCTL,0,SET_GLOBAL_OUT_NAK);
        }
    }
    if let Some(start)=s.iso_disable_started{
        if read(GINTSTS)&GLOBAL_OUT_NAK!=0{
            for n in 1..ENDPOINT_COUNT{
                let bit=1u16<<n;if s.iso_out_disable&bit==0{continue;}
                let ctl=epreg(OUT_CTL,n);let intr=epreg(OUT_INT,n);
                if read(ctl)&EPENA!=0{
                    write(intr,EPDISD);modify(ctl,0,SNAK|EPDIS);
                    if !wait(intr,EPDISD,EPDISD){modify(DCTL,0,CLEAR_GLOBAL_OUT_NAK);s.fail(ControllerFault::FifoTimeout);return;}
                }
                write(intr,EPDISD);s.out_rearm|=bit;s.iso_out_missed=s.iso_out_missed.saturating_add(1);
            }
            modify(DCTL,0,CLEAR_GLOBAL_OUT_NAK);s.iso_out_disable=0;s.iso_disable_started=None;
        }else if uptime_ms().wrapping_sub(start)>20{
            modify(DCTL,0,CLEAR_GLOBAL_OUT_NAK);s.fail(ControllerFault::FifoTimeout);
        }
    }
}
fn direction_ok(s:&State,n:usize,dir:UsbDirection)->bool{
    if n>=ENDPOINT_COUNT{return false;}
    let kind=(s.directions>>(2*n))&3;
    match dir{UsbDirection::In=>n<=s.max_in&&(kind==0||kind==1),UsbDirection::Out=>kind==0||kind==2}
}
fn initialize(s:&mut State){
        let trace=s.init_trace.take();
        let mark=|stage|{if let Some(hook)=trace{hook(stage);}};
        mark(ControllerInitStage::MaskInterrupts);
        modify(GAHBCFG,1|(1<<5),0);
        modify(DCTL,0,2);
        write(PCGCCTL,0);
        mark(ControllerInitStage::SelectPhy);
        // Internal FS PHY, device mode. Reuse Epsilon's peripheral clock.
        modify(GUSBCFG,(1<<29)|(1<<8)|(1<<4), (1<<30)|(1<<6));
        mark(ControllerInitStage::WaitAhb);
        if !wait(GRSTCTL,AHB_IDLE,AHB_IDLE){s.fail(ControllerFault::ClockOrResetTimeout);return;}
        mark(ControllerInitStage::CoreReset);
        write(GRSTCTL,CORE_RESET);
        if !wait(GRSTCTL,CORE_RESET,0){s.fail(ControllerFault::ClockOrResetTimeout);return;}
        mark(ControllerInitStage::RestorePhy);
        modify(GAHBCFG,1|(1<<5),0);
        modify(GCCFG,0,1<<16);
        write(PCGCCTL,0);
        modify(GUSBCFG,15<<10,s.trdt<<10);
        modify(DCTL,0,2);
        mark(ControllerInitStage::DeviceConfig);
        modify(DCFG,3|(3<<11)|(0x7f<<4),3);
        mark(ControllerInitStage::EndpointSetup);
        reset_endpoints(s);
        if s.fault!=ControllerFault::None{return;}
        write(GINTSTS,USBRST|ENUMDNE|SUSPEND|WAKE);
        write(GINTMSK,(EVENTS&!OEPINT)|if cfg!(feature="experimental-isochronous"){ISO_EVENTS}else{0});
        // Stay soft-disconnected through allocator finalization. The
        // first poll with a present cable attaches the initialized core.
        mark(ControllerInitStage::Connect);
        s.attached=false;
        mark(ControllerInitStage::Ready);
}
impl UsbBus for N0120Bus {
    fn alloc_ep(&mut self,dir:UsbDirection,addr:Option<EndpointAddress>,ty:EndpointType,mps:u16,interval:u8)->Result<EndpointAddress>{
        let iso=matches!(ty,EndpointType::Isochronous{..});
        if iso{
            if !cfg!(feature="experimental-isochronous")||interval!=1||mps==0||mps>1023{return Err(UsbError::Unsupported);}
        }else{
            if !matches!(ty,EndpointType::Control|EndpointType::Bulk|EndpointType::Interrupt){return Err(UsbError::Unsupported);}
            if !matches!(mps,8|16|32|64)&&ty!=EndpointType::Interrupt{return Err(UsbError::Unsupported);}
            if mps==0||mps>64||ty==EndpointType::Interrupt&&interval==0{return Err(UsbError::Unsupported);}
        }
        let s=self.state.get_mut();
        let available=|n:usize|direction_ok(s,n,dir)&&(n==0)==(ty==EndpointType::Control)
            && if dir==UsbDirection::In{s.ins[n].is_none()}else{s.outs[n].is_none()};
        let n=if let Some(a)=addr{
            if a.direction()!=dir||!available(a.index()){return Err(UsbError::InvalidEndpoint);}
            a.index()
        }else{(0..ENDPOINT_COUNT).find(|&n|available(n)).ok_or(UsbError::EndpointOverflow)?};
        let c=Some(Config{mps,ty});
        if dir==UsbDirection::In{s.ins[n]=c;}else{s.outs[n]=c;}
        if layout(s).is_none(){if dir==UsbDirection::In{s.ins[n]=None;}else{s.outs[n]=None;}return Err(UsbError::EndpointOverflow);}
        if dir==UsbDirection::Out{if let Err(e)=s.packets.allocate(n,mps as usize){s.outs[n]=None;return Err(e);}}
        Ok(EndpointAddress::from_parts(n,dir))
    }
    fn enable(&mut self){
        initialize(self.state.get_mut());
    }

    fn reset(&self){self.with(|s|{if s.fault==ControllerFault::None {reset_endpoints(s);}});}
    fn set_device_address(&self,addr:u8){self.with(|s|{if s.fault==ControllerFault::None{modify(DCFG,0x7f<<4,(u32::from(addr)&0x7f)<<4);}});}
    fn write(&self,ep:EndpointAddress,buf:&[u8])->Result<usize>{
        self.with(|s|{
            if s.fault!=ControllerFault::None||s.reconnect_at.is_some(){return Err(UsbError::InvalidState);}
            if !ep.is_in()||!Self::endpoint_valid(s,ep){return Err(UsbError::InvalidEndpoint);}
            if ep.index()!=0&&!s.configured{return Err(UsbError::WouldBlock);}
            let n=ep.index();let bit=1u16<<n;
            if buf.len()>usize::from(s.ins[n].unwrap().mps){return Err(UsbError::BufferOverflow);}
            if s.in_pending&bit!=0 || read(epreg(IN_SIZE,n))&pktmask(n)!=0{return Err(UsbError::WouldBlock);}
            if read(epreg(IN_CTL,n))&STALL!=0{return Err(UsbError::WouldBlock);}
            if buf.len().div_ceil(4)>((read(epreg(IN_FREE,n))&0xffff) as usize){return Err(UsbError::WouldBlock);}
            write(epreg(IN_INT,n),XFRC);
            let iso=s.ins[n].unwrap().iso();
            write(epreg(IN_SIZE,n),PKTCNT|buf.len() as u32|if iso{1<<29}else{0});
            s.in_pending|=bit;
            if iso{modify(epreg(IN_CTL,n),FRAME_SELECT,EPENA|CNAK|next_frame_flag());}else{modify(epreg(IN_CTL,n),0,EPENA|CNAK);}
            for chunk in buf.chunks(4){let mut w=[0u8;4];w[..chunk.len()].copy_from_slice(chunk);write(fifo(n),u32::from_le_bytes(w));}
            Ok(buf.len())
        })
    }
    fn read(&self,ep:EndpointAddress,buf:&mut [u8])->Result<usize>{
        self.with(|s|{
            if s.fault!=ControllerFault::None{return Err(UsbError::InvalidState);}
            if !ep.is_out()||!Self::endpoint_valid(s,ep){return Err(UsbError::InvalidEndpoint);}
            if ep.index()!=0&&!s.configured{return Err(UsbError::WouldBlock);}
            let n=ep.index();let bit=1u16<<n;let len=s.packets.take(n,buf)?;
            if s.out_rearm&bit!=0&&s.iso_out_disable&bit==0&&arm_out(s,n){s.out_rearm&=!bit;}
            Ok(len)
        })
    }
    fn set_stalled(&self,ep:EndpointAddress,stalled:bool){
        self.with(|s|{
            if s.fault!=ControllerFault::None||!Self::endpoint_valid(s,ep){return;}
            let n=ep.index();if (if ep.is_in(){s.ins[n]}else{s.outs[n]}).is_some_and(Config::iso){return;}
            let bit=1u16<<n;let reg=epreg(if ep.is_in(){IN_CTL}else{OUT_CTL},n);
            modify(reg,STALL,if stalled{STALL}else if n!=0{DATA0}else{0});
            if !stalled && ep.is_out() && !s.packets.present(n) && s.out_rearm&bit!=0&&s.iso_out_disable&bit==0&&arm_out(s,n){s.out_rearm&=!bit;}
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
            modify(DCTL,1,2);s.attached=false;s.clear_transfer();s.configured=false;s.suspended_at=None;s.remote_signaled=false;
            s.reconnect_at=Some(uptime_ms());Ok(())
        })
    }
    fn poll(&self)->PollResult{
        self.with(|s|{
            if s.fault!=ControllerFault::None{return PollResult::None;}
            if let Some(start)=s.reconnect_at{
                if uptime_ms().wrapping_sub(start)<100{return PollResult::None;}
                s.reconnect_at=None;
                initialize(s);return PollResult::None;
            }
            if !s.attached {
                // Session already requires this exact firmware VBUS ABI.
                if !unsafe { crate::peripheral::is_plugged() } {return PollResult::None;}
                modify(DCTL,2,0);s.attached=true;
                return PollResult::None;
            }
            let events=read(GINTSTS);
            if events&USBRST!=0{
                write(GINTSTS,USBRST);
                s.clear_transfer();s.configured=false;s.suspended_at=None;s.remote_signaled=false;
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
            service_iso(s,events);
            if s.fault!=ControllerFault::None{return PollResult::None;}
            let mut out=0u16;
            for n in 0..ENDPOINT_COUNT{
                let bit=1u16<<n;
                if s.ins[n].is_some()&&read(epreg(IN_INT,n))&XFRC!=0{
                    write(epreg(IN_INT,n),XFRC);
                    if s.in_pending&bit!=0{s.in_pending&=!bit;s.in_complete|=bit;}
                }
                if s.packets.kind(n)==Some(Kind::Out){out|=bit;}
            }
            let setup=s.packets.kind(0)==Some(Kind::Setup)&&s.setup_complete;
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
