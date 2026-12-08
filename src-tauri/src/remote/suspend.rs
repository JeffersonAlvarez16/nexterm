//! A pre-dispatch fence, independent of the watchdog's scheduling order.
use std::io;

const SAMPLE_TOLERANCE_NS: i128 = 1_000_000;

pub(super) struct SuspendFence {
    latest_offset_at_enable: i128,
    #[cfg(test)]
    pub simulated_suspend: std::sync::atomic::AtomicBool,
}

impl SuspendFence {
    pub fn new() -> io::Result<Self> {
        let (earliest, latest) = offsets()?;
        if latest - earliest > SAMPLE_TOLERANCE_NS {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Unstable suspend clock sample",
            ));
        }
        Ok(Self {
            latest_offset_at_enable: latest,
            #[cfg(test)]
            simulated_suspend: false.into(),
        })
    }

    pub fn unchanged(&self) -> bool {
        #[cfg(test)]
        if self
            .simulated_suspend
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return false;
        }
        // Bracket the sampled offset to exclude ordinary scheduling latency.
        // Allow 1 ms of platform clock resolution/jitter, not a watchdog tick.
        offsets().is_ok_and(|(earliest, latest)| {
            latest - earliest <= SAMPLE_TOLERANCE_NS
                && earliest <= self.latest_offset_at_enable + SAMPLE_TOLERANCE_NS
        })
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn offsets() -> io::Result<(i128, i128)> {
    #[cfg(target_os = "macos")]
    const CLOCKS: (libc::clockid_t, libc::clockid_t) =
        (libc::CLOCK_UPTIME_RAW, libc::CLOCK_MONOTONIC_RAW);
    #[cfg(target_os = "linux")]
    const CLOCKS: (libc::clockid_t, libc::clockid_t) =
        (libc::CLOCK_MONOTONIC, libc::CLOCK_BOOTTIME);

    fn ns(clock: libc::clockid_t) -> io::Result<i128> {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `ts` is an initialized writable timespec with the expected layout.
        if unsafe { libc::clock_gettime(clock, &mut ts) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(i128::from(ts.tv_sec) * 1_000_000_000 + i128::from(ts.tv_nsec))
    }

    let before = ns(CLOCKS.0)?;
    let continuous = ns(CLOCKS.1)?;
    let after = ns(CLOCKS.0)?;
    Ok((continuous - after, continuous - before))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn offsets() -> io::Result<(i128, i128)> {
    Err(io::ErrorKind::Unsupported.into())
}
