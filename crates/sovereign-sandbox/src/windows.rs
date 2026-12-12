use crate::{build_win32_cmdline, read_pipe_bounded};
use sovereign_types::{Result, SandboxLimits, SandboxOutput, SovereignError};
use std::fs::File;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, SetHandleInformation, ERROR_ACCESS_DENIED, ERROR_SUCCESS,
    FALSE, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, STILL_ACTIVE, S_OK, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
#[cfg(test)]
use windows_sys::Win32::Security::Authorization::TRUSTEE_IS_WELL_KNOWN_GROUP;
use windows_sys::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, ACCESS_MODE, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, REVOKE_ACCESS, SE_FILE_OBJECT, TRUSTEE_IS_SID,
    TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile,
};
use windows_sys::Win32::Security::{
    AclSizeInformation, CopySid, FreeSid, GetAce, GetAclInformation, GetLengthSid,
    GetSidIdentifierAuthority, GetSidSubAuthority, GetSidSubAuthorityCount, IsValidSid,
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, CONTAINER_INHERIT_ACE,
    DACL_SECURITY_INFORMATION, INHERITED_ACE, NO_INHERITANCE, OBJECT_INHERIT_ACE,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_APP_PACKAGE_AUTHORITY, SECURITY_ATTRIBUTES,
    SECURITY_CAPABILITIES, SECURITY_MAX_SID_SIZE,
};
#[cfg(test)]
use windows_sys::Win32::Security::{CreateWellKnownSid, WinBuiltinAnyPackageSid};
use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
#[cfg(test)]
use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_EXECUTE, FILE_GENERIC_READ};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_PROCESS_MEMORY,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, ResumeThread, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
    EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

static PROFILE_SEQ: AtomicU64 = AtomicU64::new(0);
static ACL_MUTEX: Mutex<()> = Mutex::new(());

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn sandbox_environment(workdir: &Path) -> Vec<u16> {
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let system_drive = std::env::var("SystemDrive")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            system_root
                .get(..2)
                .filter(|p| p.ends_with(':'))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "C:".into());
    let workdir_str = workdir.to_string_lossy().into_owned();
    let mut entries = vec![
        ("LOCALAPPDATA", workdir_str.clone()),
        ("PATH", format!(r"{system_root}\System32")),
        ("SystemDrive", system_drive),
        ("SystemRoot", system_root),
        ("TEMP", workdir_str.clone()),
        ("TMP", workdir_str),
    ];
    entries.sort_by_key(|a| a.0.to_ascii_lowercase());

    let mut block = Vec::new();
    for (key, value) in entries {
        block.extend(format!("{key}={value}").encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

fn normalize_path(path: &Path) -> Result<PathBuf> {
    let abs = std::path::absolute(path).map_err(|e| {
        SovereignError::Io(format!("failed to resolve path {}: {e}", path.display()))
    })?;
    let s = abs.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        Ok(PathBuf::from(stripped))
    } else {
        Ok(abs)
    }
}

struct OwnedHandle(HANDLE);

// SAFETY: Win32 HANDLEs owned exclusively by OwnedHandle can be sent across threads
// (e.g., transferring pipe read handles to reader threads).
unsafe impl Send for OwnedHandle {}

impl OwnedHandle {
    fn new(handle: HANDLE) -> Result<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            let err = unsafe { GetLastError() };
            return Err(SovereignError::Io(format!(
                "invalid Win32 handle (GetLastError={err})"
            )));
        }
        Ok(Self(handle))
    }

    fn as_raw(&self) -> HANDLE {
        self.0
    }

    fn into_file(self) -> File {
        let raw = self.0;
        std::mem::forget(self);
        // SAFETY: `raw` is a valid, exclusively owned Win32 file/pipe handle.
        unsafe { File::from_raw_handle(raw) }
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
            self.0 = ptr::null_mut();
        }
    }
}

struct AppContainerProfile {
    name_w: Vec<u16>,
    sid: PSID,
}

const HRESULT_ERROR_ALREADY_EXISTS: i32 = 0x8007_00B7u32 as i32;

impl AppContainerProfile {
    fn create_unique() -> Result<Self> {
        let pid = std::process::id();
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        for _attempt in 0..4 {
            let seq = PROFILE_SEQ.fetch_add(1, Ordering::Relaxed);
            // Profile name limit is 64 chars.
            let name = format!(
                "MaosSovereign.{pid}.{seq}.{:08x}",
                (ts & 0xFFFF_FFFF) as u32
            );
            let name_w = wide(&name);
            let display_w = wide("MAOS Sovereign Sandbox");
            let desc_w = wide("Zero-capability per-run AppContainer");

            let mut sid: PSID = ptr::null_mut();
            let hr = unsafe {
                CreateAppContainerProfile(
                    name_w.as_ptr(),
                    display_w.as_ptr(),
                    desc_w.as_ptr(),
                    ptr::null(),
                    0,
                    &mut sid,
                )
            };
            if hr == S_OK && !sid.is_null() {
                return Ok(Self { name_w, sid });
            }
            if hr == HRESULT_ERROR_ALREADY_EXISTS {
                continue;
            }
            return Err(SovereignError::Internal(format!(
                "CreateAppContainerProfile({name}) failed: HRESULT=0x{:08x}",
                hr as u32
            )));
        }
        Err(SovereignError::Internal(
            "CreateAppContainerProfile failed after retries (profile name collision)".into(),
        ))
    }
}

impl Drop for AppContainerProfile {
    fn drop(&mut self) {
        unsafe {
            if !self.sid.is_null() {
                FreeSid(self.sid);
                self.sid = ptr::null_mut();
            }
            let hr = DeleteAppContainerProfile(self.name_w.as_ptr());
            if hr != S_OK {
                tracing::debug!(
                    "DeleteAppContainerProfile returned HRESULT=0x{:08x}",
                    hr as u32
                );
            }
        }
    }
}

struct ProcThreadAttrList {
    _backing: Vec<usize>,
    ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl ProcThreadAttrList {
    fn new_with_security_capabilities(sec_cap: &mut SECURITY_CAPABILITIES) -> Result<Self> {
        let mut size: usize = 0;
        unsafe {
            InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size);
        }
        if size == 0 {
            let err = unsafe { GetLastError() };
            return Err(SovereignError::Internal(format!(
                "InitializeProcThreadAttributeList size query failed: GetLastError={err}"
            )));
        }

        let words = size.div_ceil(std::mem::size_of::<usize>());
        let mut backing = vec![0usize; words];
        let ptr = backing.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;

        let ok = unsafe { InitializeProcThreadAttributeList(ptr, 1, 0, &mut size) };
        if ok == FALSE {
            let err = unsafe { GetLastError() };
            return Err(SovereignError::Internal(format!(
                "InitializeProcThreadAttributeList failed: GetLastError={err}"
            )));
        }

        let list = Self {
            _backing: backing,
            ptr,
        };

        let ok = unsafe {
            UpdateProcThreadAttribute(
                list.ptr,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                sec_cap as *mut SECURITY_CAPABILITIES as *mut _,
                std::mem::size_of::<SECURITY_CAPABILITIES>(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        if ok == FALSE {
            let err = unsafe { GetLastError() };
            return Err(SovereignError::Internal(format!(
                "UpdateProcThreadAttribute failed: GetLastError={err}"
            )));
        }

        Ok(list)
    }
}

impl Drop for ProcThreadAttrList {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.ptr);
        }
    }
}

fn apply_sid_acl(
    path: &Path,
    sid: PSID,
    trustee_type: i32,
    access_mode: ACCESS_MODE,
    access_mask: u32,
    inheritance: u32,
) -> Result<()> {
    let _acl_guard = ACL_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let mut path_w = wide(&path.to_string_lossy());
    let mut old_dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();

    let rc = unsafe {
        GetNamedSecurityInfoW(
            path_w.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut old_dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(SovereignError::Io(format!(
            "GetNamedSecurityInfoW({}) failed with Win32 error {rc}",
            path.display()
        )));
    }

    let ea = EXPLICIT_ACCESS_W {
        grfAccessPermissions: access_mask,
        grfAccessMode: access_mode,
        grfInheritance: inheritance,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: trustee_type,
            ptstrName: sid as *mut u16,
        },
    };

    let mut new_dacl: *mut ACL = ptr::null_mut();
    let rc_acl = unsafe { SetEntriesInAclW(1, &ea, old_dacl, &mut new_dacl) };
    if rc_acl != ERROR_SUCCESS {
        if !sd.is_null() {
            unsafe { LocalFree(sd) };
        }
        return Err(SovereignError::Io(format!(
            "SetEntriesInAclW({}) failed with Win32 error {rc_acl}",
            path.display()
        )));
    }

    let rc_set = unsafe {
        SetNamedSecurityInfoW(
            path_w.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            new_dacl,
            ptr::null_mut(),
        )
    };

    unsafe {
        if !new_dacl.is_null() {
            LocalFree(new_dacl as _);
        }
        if !sd.is_null() {
            LocalFree(sd);
        }
    }

    if rc_set != ERROR_SUCCESS {
        return Err(SovereignError::Io(format!(
            "SetNamedSecurityInfoW({}) failed with Win32 error {rc_set}",
            path.display()
        )));
    }

    Ok(())
}

struct WorkdirAclGuard<'a> {
    path: &'a Path,
    sid: PSID,
}

impl Drop for WorkdirAclGuard<'_> {
    fn drop(&mut self) {
        if let Err(err) = apply_sid_acl(
            self.path,
            self.sid,
            TRUSTEE_IS_USER,
            REVOKE_ACCESS,
            0,
            NO_INHERITANCE,
        ) {
            tracing::debug!(
                path = %self.path.display(),
                error = %err,
                "failed to revoke temporary AppContainer SID ACE from workdir"
            );
        }
    }
}

fn is_under_system_root(path: &Path) -> bool {
    let Some(sys_root) = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("WINDIR"))
    else {
        return false;
    };
    let sys_norm = normalize_path(Path::new(&sys_root))
        .unwrap_or_else(|_| PathBuf::from(sys_root))
        .to_string_lossy()
        .to_ascii_lowercase();
    let path_norm = path.to_string_lossy().to_ascii_lowercase();
    Path::new(&path_norm).starts_with(Path::new(&sys_norm))
}

fn append_exe(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".exe");
    PathBuf::from(os)
}

fn has_windows_exe_ext(cmd: &str) -> bool {
    Path::new(cmd)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("com"))
}

fn check_candidate_exe(candidate: &Path, already_has_exe_ext: bool) -> Result<Option<PathBuf>> {
    if already_has_exe_ext {
        if candidate.is_file() {
            return Ok(Some(normalize_path(candidate)?));
        }
        return Ok(None);
    }

    let with_exe = append_exe(candidate);
    if with_exe.is_file() {
        return Ok(Some(normalize_path(&with_exe)?));
    }
    Ok(None)
}

fn resolve_executable(cmd: &str, workdir: &Path) -> Result<Option<PathBuf>> {
    let has_exe_ext = has_windows_exe_ext(cmd);
    let p = Path::new(cmd);
    if p.is_absolute() || cmd.contains('\\') || cmd.contains('/') {
        let joined = if p.is_absolute() {
            p.to_path_buf()
        } else {
            workdir.join(p)
        };
        let norm = normalize_path(&joined)?;
        if let Some(found) = check_candidate_exe(&norm, has_exe_ext)? {
            return Ok(Some(found));
        }
        // Reject explicit non-.exe/.com file targets (e.g. `.txt` or key files) fail-closed.
        if norm.exists() && !has_exe_ext {
            return Err(SovereignError::PolicyDenied(format!(
                "sandbox command '{}' must reference a .exe/.com binary inside workdir or %SystemRoot%",
                norm.display()
            )));
        }
        return Ok(None);
    }

    let in_workdir = workdir.join(cmd);
    if let Some(found) = check_candidate_exe(&in_workdir, has_exe_ext)? {
        return Ok(Some(found));
    }
    if in_workdir.exists() && !has_exe_ext {
        return Err(SovereignError::PolicyDenied(format!(
            "sandbox command '{}' must reference a .exe/.com binary",
            cmd
        )));
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if let Some(found) = check_candidate_exe(&dir.join(cmd), has_exe_ext)? {
                return Ok(Some(found));
            }
        }
    }

    Ok(None)
}

#[cfg(test)]
fn grant_all_app_packages_rx(path: &Path) -> Result<()> {
    let mut sid_buf =
        [0usize; (SECURITY_MAX_SID_SIZE as usize).div_ceil(std::mem::size_of::<usize>())];
    let mut sid_len = (sid_buf.len() * std::mem::size_of::<usize>()) as u32;
    let sid_ptr = sid_buf.as_mut_ptr() as PSID;
    let ok = unsafe {
        CreateWellKnownSid(
            WinBuiltinAnyPackageSid,
            ptr::null_mut(),
            sid_ptr,
            &mut sid_len,
        )
    };
    if ok == FALSE {
        let err = unsafe { GetLastError() };
        return Err(SovereignError::Internal(format!(
            "CreateWellKnownSid(WinBuiltinAnyPackageSid) failed: GetLastError={err}"
        )));
    }
    apply_sid_acl(
        path,
        sid_ptr,
        TRUSTEE_IS_WELL_KNOWN_GROUP,
        GRANT_ACCESS,
        FILE_GENERIC_READ | FILE_GENERIC_EXECUTE,
        NO_INHERITANCE,
    )
}

fn create_pipe_pair(child_is_read: bool) -> Result<(OwnedHandle, OwnedHandle)> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: 1,
    };
    let mut read_h: HANDLE = ptr::null_mut();
    let mut write_h: HANDLE = ptr::null_mut();
    let ok = unsafe { CreatePipe(&mut read_h, &mut write_h, &sa, 0) };
    if ok == FALSE {
        let err = unsafe { GetLastError() };
        return Err(SovereignError::Io(format!(
            "CreatePipe failed: GetLastError={err}"
        )));
    }
    let read_owned = OwnedHandle::new(read_h)?;
    let write_owned = OwnedHandle::new(write_h)?;

    let parent_raw = if child_is_read {
        write_owned.as_raw()
    } else {
        read_owned.as_raw()
    };
    let ok = unsafe { SetHandleInformation(parent_raw, HANDLE_FLAG_INHERIT, 0) };
    if ok == FALSE {
        let err = unsafe { GetLastError() };
        return Err(SovereignError::Io(format!(
            "SetHandleInformation failed: GetLastError={err}"
        )));
    }

    Ok((read_owned, write_owned))
}

fn create_and_assign_job(process: HANDLE, limits: &SandboxLimits) -> Result<OwnedHandle> {
    let job_raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    let job = OwnedHandle::new(job_raw)?;

    let mut job_limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    let mut flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if limits.max_processes > 0 {
        flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        job_limits.BasicLimitInformation.ActiveProcessLimit = limits.max_processes;
    }
    if limits.max_memory_mb > 0 {
        flags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        job_limits.ProcessMemoryLimit = (limits.max_memory_mb as usize).saturating_mul(1024 * 1024);
    }
    job_limits.BasicLimitInformation.LimitFlags = flags;

    let ok = unsafe {
        SetInformationJobObject(
            job.as_raw(),
            JobObjectExtendedLimitInformation,
            &mut job_limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *mut _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == FALSE {
        let err = unsafe { GetLastError() };
        return Err(SovereignError::Internal(format!(
            "SetInformationJobObject failed: GetLastError={err}"
        )));
    }

    let ok = unsafe { AssignProcessToJobObject(job.as_raw(), process) };
    if ok == FALSE {
        let err = unsafe { GetLastError() };
        return Err(SovereignError::Internal(format!(
            "AssignProcessToJobObject failed: GetLastError={err}"
        )));
    }

    Ok(job)
}

pub(crate) fn run_blocking(
    cmd: &str,
    args: &[String],
    workdir: &Path,
    limits: &SandboxLimits,
) -> Result<SandboxOutput> {
    std::fs::create_dir_all(workdir).map_err(|e| {
        SovereignError::Io(format!(
            "failed to create sandbox workdir {}: {e}",
            workdir.display()
        ))
    })?;
    let workdir_norm = normalize_path(workdir)?;

    let profile = AppContainerProfile::create_unique()?;

    apply_sid_acl(
        &workdir_norm,
        profile.sid,
        TRUSTEE_IS_USER,
        GRANT_ACCESS,
        FILE_ALL_ACCESS,
        OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
    )?;
    let _workdir_acl_guard = WorkdirAclGuard {
        path: &workdir_norm,
        sid: profile.sid,
    };

    let resolved_exe = resolve_executable(cmd, &workdir_norm)?;
    if let Some(ref exe_path) = resolved_exe {
        if !has_windows_exe_ext(&exe_path.to_string_lossy())
            || (!exe_path.starts_with(&workdir_norm) && !is_under_system_root(exe_path))
        {
            return Err(SovereignError::PolicyDenied(format!(
                "sandbox command '{}' is outside scratch workdir '{}' and %SystemRoot% (stage workspace executables via inputs)",
                exe_path.display(),
                workdir_norm.display()
            )));
        }
    } else {
        let p = Path::new(cmd);
        if p.is_absolute() || cmd.contains('\\') || cmd.contains('/') {
            let joined = if p.is_absolute() {
                p.to_path_buf()
            } else {
                workdir_norm.join(p)
            };
            let norm = normalize_path(&joined)?;
            if !has_windows_exe_ext(&norm.to_string_lossy())
                || (!norm.starts_with(&workdir_norm) && !is_under_system_root(&norm))
            {
                return Err(SovereignError::PolicyDenied(format!(
                    "sandbox command '{}' is outside scratch workdir '{}' and %SystemRoot%",
                    norm.display(),
                    workdir_norm.display()
                )));
            }
        }
    }

    let mut sec_cap = SECURITY_CAPABILITIES {
        AppContainerSid: profile.sid,
        Capabilities: ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let attr_list = ProcThreadAttrList::new_with_security_capabilities(&mut sec_cap)?;

    let (stdin_read, stdin_write) = create_pipe_pair(true)?;
    let (stdout_read, stdout_write) = create_pipe_pair(false)?;
    let (stderr_read, stderr_write) = create_pipe_pair(false)?;

    let cmdline_str = match &resolved_exe {
        Some(exe) => build_win32_cmdline(&exe.to_string_lossy(), args),
        None => build_win32_cmdline(cmd, args),
    };
    let mut cmd_w = wide(&cmdline_str);
    let workdir_w = wide(&workdir_norm.to_string_lossy());
    let app_name_w = resolved_exe.as_ref().map(|p| wide(&p.to_string_lossy()));
    let env_block = sandbox_environment(&workdir_norm);

    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    si.StartupInfo.hStdInput = stdin_read.as_raw();
    si.StartupInfo.hStdOutput = stdout_write.as_raw();
    si.StartupInfo.hStdError = stderr_write.as_raw();
    si.lpAttributeList = attr_list.ptr;

    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    let ok = unsafe {
        CreateProcessW(
            app_name_w.as_ref().map_or(ptr::null(), |w| w.as_ptr()),
            cmd_w.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT
                | CREATE_SUSPENDED
                | CREATE_NO_WINDOW
                | CREATE_UNICODE_ENVIRONMENT,
            env_block.as_ptr().cast(),
            workdir_w.as_ptr(),
            &si.StartupInfo,
            &mut pi,
        )
    };

    // Close parent's copies of child pipe ends (and stdin_write for immediate EOF) right away.
    drop(stdin_read);
    drop(stdin_write);
    drop(stdout_write);
    drop(stderr_write);

    if ok == FALSE {
        let err = unsafe { GetLastError() };
        if err == ERROR_ACCESS_DENIED {
            return Err(SovereignError::PolicyDenied(format!(
                "CreateProcessW({cmd}) denied by AppContainer (GetLastError=5): ensure 'ALL APPLICATION PACKAGES' (S-1-15-2-1) has Read+Execute ACL on the executable and runtime folder"
            )));
        }
        return Err(SovereignError::Io(format!(
            "CreateProcessW({cmd}) failed: GetLastError={err}"
        )));
    }

    let proc_handle = OwnedHandle::new(pi.hProcess)?;
    let thread_handle = OwnedHandle::new(pi.hThread)?;

    let job = match create_and_assign_job(proc_handle.as_raw(), limits) {
        Ok(job) => job,
        Err(err) => {
            unsafe {
                TerminateProcess(proc_handle.as_raw(), 1);
            }
            return Err(err);
        }
    };

    let resume_rc = unsafe { ResumeThread(thread_handle.as_raw()) };
    if resume_rc == u32::MAX {
        let err = unsafe { GetLastError() };
        unsafe { TerminateJobObject(job.as_raw(), 1) };
        return Err(SovereignError::Internal(format!(
            "ResumeThread failed: GetLastError={err}"
        )));
    }
    drop(thread_handle);

    let max_out = limits.max_output_bytes;
    let stdout_file = stdout_read.into_file();
    let stderr_file = stderr_read.into_file();

    let stdout_thread = std::thread::spawn(move || read_pipe_bounded(stdout_file, max_out));
    let stderr_thread = std::thread::spawn(move || read_pipe_bounded(stderr_file, max_out));

    let wait_ms = u32::try_from(limits.timeout_ms).unwrap_or(u32::MAX - 1);
    let wait_rc = unsafe { WaitForSingleObject(proc_handle.as_raw(), wait_ms) };
    let timed_out = if wait_rc == WAIT_TIMEOUT {
        unsafe {
            TerminateJobObject(job.as_raw(), 1);
            WaitForSingleObject(proc_handle.as_raw(), 5_000);
        }
        true
    } else if wait_rc == WAIT_OBJECT_0 {
        false
    } else {
        let err = unsafe { GetLastError() };
        unsafe { TerminateJobObject(job.as_raw(), 1) };
        return Err(SovereignError::Internal(format!(
            "WaitForSingleObject failed (rc={wait_rc}, GetLastError={err})"
        )));
    };

    let mut raw_exit_code: u32 = 1;
    let exit_ok = unsafe { GetExitCodeProcess(proc_handle.as_raw(), &mut raw_exit_code) };
    let exit_code = if exit_ok == FALSE || (timed_out && raw_exit_code == STILL_ACTIVE as u32) {
        -1
    } else {
        raw_exit_code as i32
    };

    // Ensure job is closed after process completes so any lingering grandchildren cannot hold pipes open.
    drop(proc_handle);
    drop(job);

    let stdout = stdout_thread
        .join()
        .map_err(|_| SovereignError::Internal("stdout reader thread panicked".into()))?
        .map_err(|e| SovereignError::Io(format!("stdout pipe read failed: {e}")))?;
    let stderr = stderr_thread
        .join()
        .map_err(|_| SovereignError::Internal("stderr reader thread panicked".into()))?
        .map_err(|e| SovereignError::Io(format!("stderr pipe read failed: {e}")))?;

    Ok(SandboxOutput {
        exit_code,
        stdout,
        stderr,
        timed_out,
        isolation_tier: "windows_appcontainer".into(),
    })
}

pub(crate) fn run_repo_command_blocking(
    argv: &[String],
    cwd: &Path,
    env_pairs: &[(String, String)],
    limits: &SandboxLimits,
) -> Result<SandboxOutput> {
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(cwd)
        .env_clear()
        .envs(env_pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd.spawn().map_err(|e| {
        SovereignError::Io(format!("failed spawning repo command '{}': {e}", argv[0]))
    })?;

    let proc_handle = child.as_raw_handle() as HANDLE;
    let job = match create_and_assign_job(proc_handle, limits) {
        Ok(job) => job,
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
    };

    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| SovereignError::Internal("repo command stdout pipe missing".into()))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| SovereignError::Internal("repo command stderr pipe missing".into()))?;
    let max_out = limits.max_output_bytes;
    let stdout_thread = std::thread::spawn(move || read_pipe_bounded(stdout_pipe, max_out));
    let stderr_thread = std::thread::spawn(move || read_pipe_bounded(stderr_pipe, max_out));

    let wait_ms = u32::try_from(limits.timeout_ms).unwrap_or(u32::MAX - 1);
    let wait_rc = unsafe { WaitForSingleObject(proc_handle, wait_ms) };
    let timed_out = if wait_rc == WAIT_TIMEOUT {
        unsafe {
            TerminateJobObject(job.as_raw(), 1);
            WaitForSingleObject(proc_handle, 5_000);
        }
        true
    } else if wait_rc == WAIT_OBJECT_0 {
        false
    } else {
        let err = unsafe { GetLastError() };
        unsafe { TerminateJobObject(job.as_raw(), 1) };
        let _ = child.wait();
        return Err(SovereignError::Internal(format!(
            "WaitForSingleObject failed (rc={wait_rc}, GetLastError={err})"
        )));
    };

    let exit_status = child.wait().map_err(|e| {
        SovereignError::Io(format!("failed waiting for repo command '{}': {e}", argv[0]))
    })?;
    let exit_code = if timed_out {
        -1
    } else {
        exit_status.code().unwrap_or(-1)
    };

    drop(job);

    let stdout = stdout_thread
        .join()
        .map_err(|_| SovereignError::Internal("stdout reader thread panicked".into()))?
        .map_err(|e| SovereignError::Io(format!("stdout pipe read failed: {e}")))?;
    let stderr = stderr_thread
        .join()
        .map_err(|_| SovereignError::Internal("stderr reader thread panicked".into()))?
        .map_err(|e| SovereignError::Io(format!("stderr pipe read failed: {e}")))?;

    Ok(SandboxOutput {
        exit_code,
        stdout,
        stderr,
        timed_out,
        isolation_tier: "windows_job_object".into(),
    })
}

/// Returns true when `psid` is a per-app AppContainer SID (`S-1-15-2-<8 subauthorities>`),
/// explicitly excluding the well-known `ALL APPLICATION PACKAGES` group (`S-1-15-2-1`).
unsafe fn is_per_app_container_sid(psid: PSID) -> bool {
    if psid.is_null() || IsValidSid(psid) == FALSE {
        return false;
    }
    let auth = GetSidIdentifierAuthority(psid);
    let sub_count_ptr = GetSidSubAuthorityCount(psid);
    if auth.is_null() || sub_count_ptr.is_null() {
        return false;
    }
    if (*auth).Value != SECURITY_APP_PACKAGE_AUTHORITY.Value {
        return false;
    }
    let sub_count = *sub_count_ptr;
    if sub_count < 3 {
        return false;
    }
    let first_sub = GetSidSubAuthority(psid, 0);
    !first_sub.is_null() && *first_sub == 2
}

/// Revoke any leftover explicit (non-inherited) per-app AppContainer ACEs on `path`.
pub(crate) fn revoke_stale_appcontainer_aces(path: &Path) -> Result<usize> {
    if !path.exists() {
        return Ok(0);
    }
    let norm = normalize_path(path)?;
    let mut stale_sids: Vec<Vec<u8>> = Vec::new();
    {
        let _acl_guard = ACL_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let path_w = wide(&norm.to_string_lossy());
        let mut old_dacl: *mut ACL = ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();

        let rc = unsafe {
            GetNamedSecurityInfoW(
                path_w.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut old_dacl,
                ptr::null_mut(),
                &mut sd,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(SovereignError::Io(format!(
                "GetNamedSecurityInfoW({}) failed with Win32 error {rc}",
                norm.display()
            )));
        }

        if !old_dacl.is_null() {
            let mut size_info = ACL_SIZE_INFORMATION {
                AceCount: 0,
                AclBytesInUse: 0,
                AclBytesFree: 0,
            };
            let ok = unsafe {
                GetAclInformation(
                    old_dacl,
                    &mut size_info as *mut ACL_SIZE_INFORMATION as *mut _,
                    std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                    AclSizeInformation,
                )
            };
            if ok != FALSE {
                for idx in 0..size_info.AceCount {
                    let mut ace_ptr: *mut core::ffi::c_void = ptr::null_mut();
                    let ace_ok = unsafe { GetAce(old_dacl, idx, &mut ace_ptr) };
                    if ace_ok == FALSE || ace_ptr.is_null() {
                        continue;
                    }
                    let header = unsafe { *(ace_ptr as *const ACE_HEADER) };
                    if (u32::from(header.AceFlags) & INHERITED_ACE) != 0 {
                        continue;
                    }
                    // ACCESS_ALLOWED_ACE_TYPE (0) or ACCESS_DENIED_ACE_TYPE (1)
                    if header.AceType != 0 && header.AceType != 1 {
                        continue;
                    }
                    let sid_ptr = unsafe {
                        &(*(ace_ptr as *const ACCESS_ALLOWED_ACE)).SidStart as *const u32
                    } as PSID;
                    if unsafe { is_per_app_container_sid(sid_ptr) } {
                        let sid_len = unsafe { GetLengthSid(sid_ptr) } as usize;
                        if sid_len > 0 && sid_len <= SECURITY_MAX_SID_SIZE as usize {
                            let mut buf = vec![0u8; sid_len];
                            let copied = unsafe {
                                CopySid(sid_len as u32, buf.as_mut_ptr() as PSID, sid_ptr)
                            };
                            if copied != FALSE && !stale_sids.iter().any(|s| s == &buf) {
                                stale_sids.push(buf);
                            }
                        }
                    }
                }
            }
        }

        if !sd.is_null() {
            unsafe { LocalFree(sd) };
        }
    }

    let mut revoked = 0usize;
    for mut sid_bytes in stale_sids {
        let sid_ptr = sid_bytes.as_mut_ptr() as PSID;
        apply_sid_acl(
            &norm,
            sid_ptr,
            TRUSTEE_IS_USER,
            REVOKE_ACCESS,
            0,
            NO_INHERITANCE,
        )?;
        revoked += 1;
    }
    Ok(revoked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_revokes_leaked_per_app_sid_without_touching_all_app_packages() {
        let root = std::env::temp_dir().join(format!(
            "sovereign_sbx_sweep_unit_{}_{}",
            std::process::id(),
            PROFILE_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        grant_all_app_packages_rx(&root).unwrap();
        let leaked_profile = AppContainerProfile::create_unique().unwrap();
        apply_sid_acl(
            &root,
            leaked_profile.sid,
            TRUSTEE_IS_USER,
            GRANT_ACCESS,
            FILE_ALL_ACCESS,
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
        )
        .unwrap();

        let revoked = revoke_stale_appcontainer_aces(&root).unwrap();
        assert_eq!(revoked, 1);

        let icacls = std::process::Command::new("icacls")
            .arg(&root)
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&icacls.stdout);
        // Well-known ALL APPLICATION PACKAGES (S-1-15-2-1) stays intact while S-1-15-2-<app> is gone.
        assert!(out.contains("S-1-15-2-1") || out.contains("ALL APPLICATION PACKAGES"));
        assert!(!out.contains("S-1-15-2-") || out.matches("S-1-15-2-").count() <= 1);
        assert_eq!(revoke_stale_appcontainer_aces(&root).unwrap(), 0);

        drop(leaked_profile);
        let _ = std::fs::remove_dir_all(&root);
    }
}
