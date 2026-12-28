use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_MORE_DATA, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};

pub(super) struct WindowsJob {
    handle: isize,
}

// Win32 Job HANDLE is safe to send/share across threads for assignment and termination.
unsafe impl Send for WindowsJob {}
unsafe impl Sync for WindowsJob {}

impl WindowsJob {
    pub fn new() -> Option<Self> {
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(handle);
                return None;
            }
            Some(Self {
                handle: handle as isize,
            })
        }
    }

    pub fn assign_pid(&self, pid: u32) -> bool {
        unsafe {
            let proc_handle = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if proc_handle.is_null() {
                return false;
            }
            let ok = AssignProcessToJobObject(self.handle as HANDLE, proc_handle);
            CloseHandle(proc_handle);
            ok != 0
        }
    }

    pub fn terminate(&self) {
        unsafe {
            let _ = TerminateJobObject(self.handle as HANDLE, 1);
        }
    }

    pub fn list_pids(&self) -> Vec<u32> {
        const HEADER_BYTES: usize = offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
        const WORD_BYTES: usize = size_of::<usize>();
        let header_words = HEADER_BYTES.div_ceil(WORD_BYTES);
        let mut slot_cap: usize = 128;

        for attempt in 0..2 {
            let mut buf = vec![0usize; header_words + slot_cap];
            let byte_len = (buf.len() * WORD_BYTES) as u32;
            let mut returned: u32 = 0;

            let ok = unsafe {
                QueryInformationJobObject(
                    self.handle as HANDLE,
                    JobObjectBasicProcessIdList,
                    buf.as_mut_ptr() as *mut c_void,
                    byte_len,
                    &mut returned,
                )
            };

            let header = unsafe { &*(buf.as_ptr() as *const JOBOBJECT_BASIC_PROCESS_ID_LIST) };

            if ok != 0 {
                let count = (header.NumberOfProcessIdsInList as usize).min(slot_cap);
                let list_ptr =
                    unsafe { (buf.as_ptr() as *const u8).add(HEADER_BYTES) as *const usize };
                let mut pids = Vec::with_capacity(count);
                for idx in 0..count {
                    let raw_pid = unsafe { *list_ptr.add(idx) };
                    if raw_pid > 0 && raw_pid <= u32::MAX as usize {
                        pids.push(raw_pid as u32);
                    }
                }
                return pids;
            }

            let err = unsafe { GetLastError() };
            if attempt == 0 && err == ERROR_MORE_DATA {
                let assigned = header.NumberOfAssignedProcesses as usize;
                slot_cap = assigned.saturating_add(32).clamp(128, 4096);
                continue;
            }
            break;
        }

        Vec::new()
    }
}

impl Drop for WindowsJob {
    fn drop(&mut self) {
        unsafe {
            if self.handle != 0 {
                CloseHandle(self.handle as HANDLE);
            }
        }
    }
}
