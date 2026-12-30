//! For `tests/suspend_vram.py`: the call to the kernel that is to fail, and more
//! that goes wrong.

#[cfg(feature = "faults")]
static LEFT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(-1);

/// How many fail then, one after the other.
#[cfg(feature = "faults")]
static MANY: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);

/// Have the call after `calls` more of them fail, and the next ones until `many` have. The answer
/// is how many were still to come.
#[cfg(feature = "faults")]
pub fn fail_after(calls: i64, many: i64) -> i64 {
    MANY.store(many, std::sync::atomic::Ordering::SeqCst);
    LEFT.swap(calls, std::sync::atomic::Ordering::SeqCst)
}

#[cfg(feature = "faults")]
static CARELESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Have [`crate::card::Card::leave`] do nothing, for a kill to shut the game's GPU
/// address space.
#[cfg(feature = "faults")]
pub fn be_careless() {
    CARELESS.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[inline]
pub(crate) fn is_careless() -> bool {
    #[cfg(feature = "faults")]
    return CARELESS.load(std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(feature = "faults"))]
    false
}

#[cfg(feature = "faults")]
static PATIENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Give up no copy of normal memory because the disk is slow, to measure it.
#[cfg(feature = "faults")]
pub fn be_patient() {
    PATIENT.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[inline]
pub(crate) fn is_patient() -> bool {
    #[cfg(feature = "faults")]
    return PATIENT.load(std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(feature = "faults"))]
    false
}

#[cfg(feature = "faults")]
static ALL_TRACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Go on as where any program may trace any other: see [`crate::can_adopt`].
#[cfg(feature = "faults")]
pub fn let_all_trace() {
    ALL_TRACE.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[inline]
pub(crate) fn may_all_trace() -> bool {
    #[cfg(feature = "faults")]
    return ALL_TRACE.load(std::sync::atomic::Ordering::SeqCst);
    #[cfg(not(feature = "faults"))]
    false
}

#[inline]
pub(crate) fn pass() -> std::io::Result<()> {
    #[cfg(feature = "faults")]
    if (1 - MANY.load(std::sync::atomic::Ordering::SeqCst)..=0)
        .contains(&LEFT.fetch_sub(1, std::sync::atomic::Ordering::SeqCst))
    {
        return Err(std::io::Error::from_raw_os_error(libc::ENOMEM));
    }
    Ok(())
}
