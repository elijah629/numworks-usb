//! Owned receive packet, including explicit zero-length packet state.
use usb_device::{Result,UsbError};
const GUARD:u32=0x51a7_c0de;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub(crate) enum Kind{Setup,Out}
#[repr(C)]
pub(crate) struct Packet{low:u32,bytes:[u8;64],high:u32,len:usize,kind:Option<Kind>}
impl Packet{
    pub const fn new()->Self{Self{low:GUARD,bytes:[0;64],high:GUARD,len:0,kind:None}}
    pub fn guards_intact(&self)->bool{unsafe{core::ptr::read_volatile(&self.low)==GUARD&&core::ptr::read_volatile(&self.high)==GUARD}}
    pub fn clear(&mut self){self.len=0;self.kind=None;}
    pub fn present(&self)->bool{self.kind.is_some()}
    pub fn kind(&self)->Option<Kind>{self.kind}
    pub fn store(&mut self,kind:Kind,bytes:&[u8]){assert!(bytes.len()<=64);self.bytes[..bytes.len()].copy_from_slice(bytes);self.len=bytes.len();self.kind=Some(kind);}
    pub fn take(&mut self,out:&mut [u8])->Result<usize>{
        if !self.present(){return Err(UsbError::WouldBlock);}
        if out.len()<self.len{return Err(UsbError::BufferOverflow);}
        let n=self.len;out[..n].copy_from_slice(&self.bytes[..n]);self.clear();Ok(n)
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn zero_length_is_a_packet(){let mut p=Packet::new();assert!(matches!(p.take(&mut []),Err(UsbError::WouldBlock)));p.store(Kind::Out,&[]);assert_eq!(p.take(&mut []),Ok(0));assert!(!p.present());}
    #[test] fn exact_packet_and_short_buffer(){let mut p=Packet::new();let data=[0xa5;64];p.store(Kind::Out,&data);assert!(matches!(p.take(&mut [0;63]),Err(UsbError::BufferOverflow)));let mut out=[0;64];assert_eq!(p.take(&mut out),Ok(64));assert_eq!(out,data);assert!(p.guards_intact());}
    #[test] fn setup_replaces_old_transaction(){let mut p=Packet::new();p.store(Kind::Out,&[1;64]);p.clear();p.store(Kind::Setup,&[2;8]);assert_eq!(p.kind(),Some(Kind::Setup));let mut out=[0;8];assert_eq!(p.take(&mut out),Ok(8));assert_eq!(out,[2;8]);}
}
