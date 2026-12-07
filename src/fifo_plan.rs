//! Pure checked FIFO layout; no register access.
use crate::model::{ENDPOINT_COUNT,PHYSICAL_FIFO_WORDS};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub(crate) struct FifoPlan{pub rx:u32,pub tx:[u32;ENDPOINT_COUNT],pub total:u32}
pub(crate) fn plan(ins:[u16;ENDPOINT_COUNT],outs:[u16;ENDPOINT_COUNT])->Option<FifoPlan>{
    let max_out=outs.iter().copied().max().unwrap_or(64).max(64) as u32;
    let rx=(128+outs[1..].iter().filter(|&&m|m!=0).map(|&m|u32::from(m).div_ceil(4)+2).sum::<u32>())
        .max(32+2*max_out.div_ceil(4)+2*ENDPOINT_COUNT as u32);
    let tx=core::array::from_fn(|n|if n==0||ins[n]!=0{u32::from(ins[n]).div_ceil(4).max(16)}else{0});
    let total=rx+tx.iter().sum::<u32>();
    (total<=PHYSICAL_FIFO_WORDS as u32).then_some(FifoPlan{rx,tx,total})
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn budget(){
        let p=plan([64;9],[64;9]).unwrap();assert_eq!(p.total,416);
        assert!(plan([1023;9],[1023;9]).is_none());
        let mut a=[0;9];a[0]=64;a[1]=1023;assert!(plan(a,[0;9]).is_some());
    }
}
