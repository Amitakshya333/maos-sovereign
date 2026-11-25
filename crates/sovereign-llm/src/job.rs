use sovereign_types::{Result, SovereignError};
use std::process::Child;

/// RAII child-process guard that binds the process to a Windows JobObject
/// (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) and forcefully terminates it on `Drop`.
pub struct ChildProcessGuard {
    child: Child,
    #[cfg(windows)]
    job: Option<windows_impl::JobHandle>,
}

impl ChildProcessGuard {
    pub fn new(child: Child) -> Result<Self> {
        #[cfg(windows)]
        let job = {
            match windows_impl::create_kill_on_close_job(&child) {
                Ok(j) => Some(j),
                Err(err) => {
                    let mut child = child;
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err);
                }
            }
        };

        Ok(Self {
            child,
            #[cfg(windows)]
            job,
        })
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>> {
        self.child
            .try_wait()
            .map_err(|e| SovereignError::Internal(format!("child try_wait failed: {e}")))
    }

    pub fn shutdown(&mut self) {
        #[cfg(windows)]
        if let Some(ref job) = self.job {
            job.terminate();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for ChildProcessGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(windows)]
mod windows_impl {
    use sovereign_types::{Result, SovereignError};
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::ptr;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, FALSE, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct JobHandle(HANDLE);

    // SAFETY: Windows Job Object handles can be closed/terminated from any thread under &mut/Drop.
    unsafe impl Send for JobHandle {}
    unsafe impl Sync for JobHandle {}

    impl JobHandle {
        pub fn terminate(&self) {
            if !self.0.is_null() {
                unsafe {
                    TerminateJobObject(self.0, 1);
                }
            }
        }
    }

    impl Drop for JobHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    TerminateJobObject(self.0, 1);
                    CloseHandle(self.0);
                }
                self.0 = ptr::null_mut();
            }
        }
    }

    pub fn create_kill_on_close_job(child: &Child) -> Result<JobHandle> {
        let raw_job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if raw_job.is_null() {
            let err = unsafe { GetLastError() };
            return Err(SovereignError::Internal(format!(
                "CreateJobObjectW failed: GetLastError={err}"
            )));
        }
        let job = JobHandle(raw_job);

        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &mut info as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *mut _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == FALSE {
            let err = unsafe { GetLastError() };
            return Err(SovereignError::Internal(format!(
                "SetInformationJobObject failed: GetLastError={err}"
            )));
        }

        let proc_handle = child.as_raw_handle() as HANDLE;
        let ok = unsafe { AssignProcessToJobObject(job.0, proc_handle) };
        if ok == FALSE {
            let err = unsafe { GetLastError() };
            return Err(SovereignError::Internal(format!(
                "AssignProcessToJobObject failed: GetLastError={err}"
            )));
        }

        Ok(job)
    }
}
