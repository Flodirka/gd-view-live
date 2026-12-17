//! Every process the bench starts ends with the test process: the test
//! process joins a job object that kills its members when its last handle
//! closes. Processes started after that join the job too, so Edge, the
//! fixture host and the app never outlive a failed or stopped test run.

use std::sync::Once;

/// Put the test process into the kill-on-close job, once.
pub fn contain() {
    static ONCE: Once = Once::new();
    ONCE.call_once(join);
}

#[cfg(windows)]
fn join() {
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: plain Win32 calls with valid arguments; the job handle stays
    // open for the life of the process on purpose.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        assert!(!job.is_null(), "CreateJobObjectW failed");
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &limits as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        assert!(set != 0, "SetInformationJobObject failed");
        let joined = AssignProcessToJobObject(job, GetCurrentProcess());
        assert!(joined != 0, "AssignProcessToJobObject failed");
    }
}

#[cfg(not(windows))]
fn join() {}
