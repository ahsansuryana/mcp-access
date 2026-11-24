//! Process-tree containment, shared by the `bash` tool and the tunnel manager.
//!
//! On Windows every command runs inside a Job Object created with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Terminating the job (timeout) or dropping it (command
//! finished, tool call ended) kills the shell and every process it started, so nothing is left
//! running in the background.
//!
//! Known limit: the child is assigned to the job right after it is spawned, so a process the
//! shell starts in that first instant could escape. See `docs/DECISIONS.md`.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, RawHandle};
    use std::process::Child;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    /// Owned Job Object handle.
    pub struct Job(HANDLE);

    // SAFETY: a Job Object handle is a process-wide kernel handle. Windows allows using it
    // from any thread, and `Job` only calls thread-safe kernel functions with it.
    unsafe impl Send for Job {}
    // SAFETY: see above; all methods take `&self` and only call thread-safe kernel functions.
    unsafe impl Sync for Job {}

    impl Job {
        /// Create a kill-on-close job, or `None` if Windows refuses.
        pub fn new() -> Option<Self> {
            // SAFETY: both arguments may be null (default security, unnamed job). The call
            // returns a null handle on failure, which is checked below.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if handle.is_null() {
                return None;
            }
            // SAFETY: the struct is plain old data; all-zero is a valid "no limits" value.
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            // SAFETY: `handle` is a live job handle; `info` outlives the call and `size` is
            // its exact byte length.
            let ok = unsafe {
                SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&info).cast::<c_void>(),
                    size,
                )
            };
            if ok == 0 {
                // SAFETY: `handle` is valid and owned here; it is not used afterwards.
                unsafe { CloseHandle(handle) };
                return None;
            }
            Some(Self(handle))
        }

        /// Put a freshly spawned child into the job. Returns false if Windows refuses.
        pub fn assign(&self, child: &Child) -> bool {
            self.assign_raw(child.as_raw_handle())
        }

        /// Same as [`Job::assign`] for a child that is not a `std::process::Child`
        /// (for example a tokio child, via its raw handle). The handle must stay valid
        /// for the duration of the call.
        pub fn assign_raw(&self, handle: RawHandle) -> bool {
            // SAFETY: the caller guarantees `handle` is a live process handle for the
            // duration of the call; the job is owned by `self`.
            unsafe { AssignProcessToJobObject(self.0, handle as HANDLE) != 0 }
        }

        /// Kill every process in the job immediately.
        pub fn terminate(&self) {
            // SAFETY: `self.0` is a valid job handle. Failure only means the job is already
            // empty, so the result is ignored.
            unsafe { TerminateJobObject(self.0, 1) };
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle is owned by this value and closed exactly once. With
            // KILL_ON_JOB_CLOSE this also ends any process still inside the job.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::process::Child;

    /// Portability stub: no job objects off Windows, so only the shell itself is killed.
    pub struct Job;

    impl Job {
        /// Always available.
        pub fn new() -> Option<Self> {
            Some(Self)
        }

        /// Nothing to assign.
        pub fn assign(&self, _child: &Child) -> bool {
            true
        }

        /// Nothing to terminate beyond the shell, which the caller kills directly.
        pub fn terminate(&self) {}
    }
}

pub use imp::Job;
