//! Opt-in global critical-section backend for single-context polling only.
//! It does NOT disable CPU interrupts. It is inappropriate for any program
//! with concurrent access to critical-section protected state.
struct PollOnly;
critical_section::set_impl!(PollOnly);
unsafe impl critical_section::Impl for PollOnly {
    unsafe fn acquire() -> critical_section::RawRestoreState {}
    unsafe fn release(_: critical_section::RawRestoreState) {}
}
