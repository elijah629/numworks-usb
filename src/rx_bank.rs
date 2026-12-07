//! Compact allocation-free receive storage with independent endpoint slots.
use crate::{model::ENDPOINT_COUNT,packet::Kind};
use usb_device::{Result,UsbError};
#[cfg(feature="experimental-isochronous")]
pub(crate) const MAX_PACKET:usize=1023;
#[cfg(not(feature="experimental-isochronous"))]
pub(crate) const MAX_PACKET:usize=64;
#[cfg(feature="experimental-isochronous")]
const POOL:usize=4096;
#[cfg(not(feature="experimental-isochronous"))]
const POOL:usize=64*ENDPOINT_COUNT;
const GUARD:u32=0x51a7_c0de;
#[derive(Clone,Copy)]
struct Slot{offset:usize,capacity:usize,len:usize,kind:Option<Kind>}
impl Slot{const EMPTY:Self=Self{offset:0,capacity:0,len:0,kind:None};}
#[repr(C)]
pub(crate) struct Bank{low:u32,bytes:[u8;POOL],high:u32,slots:[Slot;ENDPOINT_COUNT],used:usize}
impl Bank{
    pub const fn new()->Self{Self{low:GUARD,bytes:[0;POOL],high:GUARD,slots:[Slot::EMPTY;ENDPOINT_COUNT],used:0}}
    pub fn allocate(&mut self,n:usize,mps:usize)->Result<()>{
        if n>=ENDPOINT_COUNT||mps==0||mps>MAX_PACKET||self.slots[n].capacity!=0{return Err(UsbError::InvalidEndpoint);}
        let end=self.used.checked_add(mps).ok_or(UsbError::EndpointOverflow)?;
        if end>POOL{return Err(UsbError::EndpointOverflow);}
        self.slots[n]=Slot{offset:self.used,capacity:mps,..Slot::EMPTY};self.used=end;Ok(())
    }
    pub fn guards_intact(&self)->bool{unsafe{core::ptr::read_volatile(&self.low)==GUARD&&core::ptr::read_volatile(&self.high)==GUARD}}
    pub fn clear(&mut self,n:usize){self.slots[n].kind=None;self.slots[n].len=0;}
    pub fn clear_all(&mut self){for n in 0..ENDPOINT_COUNT{self.clear(n);}}
    pub fn kind(&self,n:usize)->Option<Kind>{self.slots[n].kind}
    pub fn present(&self,n:usize)->bool{self.kind(n).is_some()}
    pub fn store(&mut self,n:usize,kind:Kind,bytes:&[u8])->Result<()>{
        let s=&mut self.slots[n];
        if bytes.len()>s.capacity||s.capacity==0{return Err(UsbError::BufferOverflow);}
        if s.kind.is_some(){return Err(UsbError::WouldBlock);}
        self.bytes[s.offset..s.offset+bytes.len()].copy_from_slice(bytes);s.len=bytes.len();s.kind=Some(kind);Ok(())
    }
    pub fn take(&mut self,n:usize,out:&mut[u8])->Result<usize>{
        let s=self.slots[n];
        if s.kind.is_none(){return Err(UsbError::WouldBlock);}
        if out.len()<s.len{return Err(UsbError::BufferOverflow);}
        out[..s.len].copy_from_slice(&self.bytes[s.offset..s.offset+s.len]);self.clear(n);Ok(s.len)
    }
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn independent_packets_and_zero_length(){
        let mut b=Bank::new();b.allocate(0,64).unwrap();b.allocate(1,64).unwrap();
        b.store(0,Kind::Setup,&[0xab;8]).unwrap();b.store(1,Kind::Out,&[0xcd;64]).unwrap();
        assert!(matches!(b.store(1,Kind::Out,&[]),Err(UsbError::WouldBlock)));
        let mut a=[0;64];assert_eq!(b.take(1,&mut a),Ok(64));assert_eq!(a,[0xcd;64]);
        assert_eq!(b.take(0,&mut a),Ok(8));assert_eq!(&a[..8],&[0xab;8]);
        b.store(1,Kind::Out,&[]).unwrap();assert_eq!(b.take(1,&mut []),Ok(0));assert!(b.guards_intact());
    }
    #[test]fn capacity_and_reset(){
        let mut b=Bank::new();b.allocate(0,8).unwrap();assert!(b.allocate(0,8).is_err());
        assert!(b.store(0,Kind::Out,&[0;9]).is_err());b.store(0,Kind::Out,&[1;8]).unwrap();
        assert!(matches!(b.take(0,&mut[0;7]),Err(UsbError::BufferOverflow)));
        b.clear_all();assert!(!b.present(0));b.store(0,Kind::Setup,&[2;8]).unwrap();
    }
    #[cfg(feature="experimental-isochronous")]
    #[test]fn large_packets_and_pool_exhaustion(){
        let mut b=Bank::new();for n in 0..4{b.allocate(n,1023).unwrap();}
        assert!(b.allocate(4,64).is_err());b.store(3,Kind::Out,&[0x7b;1023]).unwrap();
        let mut out=[0;1023];assert_eq!(b.take(3,&mut out),Ok(1023));assert_eq!(out,[0x7b;1023]);
    }
}
