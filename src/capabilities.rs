//! Read-only interpretation of the DWC2 hardware configuration registers.
//! IP capability is not a guarantee of board wiring or Epsilon permissions.
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub struct Capabilities {
    pub endpoint_numbers:u8,
    pub additional_in_endpoints:u8,
    pub additional_control_endpoints:u8,
    pub fifo_words:u16,
    pub host_channels:u8,
    pub operation_mode:u8,
    pub architecture:u8,
    pub hs_phy:u8,
    pub fs_phy:u8,
    pub dedicated_tx:bool,
    pub lpm:bool,
    pub battery_charging:bool,
    pub descriptor_dma:bool,
    pub hibernation:bool,
    pub direction_map:u32,
}
impl Capabilities {
    pub const fn decode(hw1:u32,hw2:u32,hw3:u32,hw4:u32)->Self{
        Self{endpoint_numbers:(((hw2>>10)&15)+1) as u8,
            additional_in_endpoints:((hw4>>26)&15) as u8,
            additional_control_endpoints:((hw4>>16)&15) as u8,
            fifo_words:(hw3>>16) as u16,host_channels:(((hw2>>14)&15)+1) as u8,
            operation_mode:(hw2&7) as u8,architecture:((hw2>>3)&3) as u8,
            hs_phy:((hw2>>6)&3) as u8,fs_phy:((hw2>>8)&3) as u8,
            dedicated_tx:hw4&(1<<25)!=0,lpm:hw3&(1<<15)!=0,
            battery_charging:hw3&(1<<14)!=0,descriptor_dma:hw4&(1<<30)!=0,
            hibernation:hw4&(1<<6)!=0,direction_map:hw1}
    }
    pub const fn in_supported(&self,n:usize)->bool{
        n<self.endpoint_numbers as usize && n<16 && ((self.direction_map>>(2*n))&3)<2
    }
    pub const fn out_supported(&self,n:usize)->bool{
        n<self.endpoint_numbers as usize && n<16 && {let d=(self.direction_map>>(2*n))&3;d==0||d==2}
    }
}
#[cfg(test)] mod tests{
    use super::*;
    #[test] fn observed_n0120(){
        let c=Capabilities::decode(0,0x229f_e190,0x03b8_d2e8,0xe3f0_0030);
        assert_eq!(c.endpoint_numbers,9);assert_eq!(c.fifo_words,952);
        assert_eq!(c.additional_in_endpoints,8);assert_eq!(c.additional_control_endpoints,0);
        assert_eq!(c.architecture,2);assert_eq!(c.hs_phy,2);assert_eq!(c.fs_phy,1);
        assert!(c.dedicated_tx&&c.lpm&&c.descriptor_dma);
        assert!(!c.in_supported(9));
    }
    #[test] fn directions(){
        let c=Capabilities::decode((1<<2)|(2<<4)|(3<<6),0x229f_e190,0x03b8_d2e8,0xe3f0_0030);
        assert!(c.in_supported(1)&&!c.out_supported(1));assert!(!c.in_supported(2)&&c.out_supported(2));
        assert!(!c.in_supported(3)&&!c.out_supported(3));assert!(!c.in_supported(usize::MAX));
    }
}
