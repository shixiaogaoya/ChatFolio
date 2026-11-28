//! 受限隔离的 `Win32` 只读进程内存访问与 `DPAPI` 封装模块。
//!
//! 全 crate 仅本文件允许声明 `allow(unsafe_code)`，且严格遵守最小权限 `0x0410`
//! 与所有内核句柄/本地堆缓冲区的 RAII 自动释放原则。

#![allow(unsafe_code)]

#[cfg(windows)]
mod platform {
    use core::ffi::c_void;
    use core::mem::{size_of, zeroed};
    use core::ptr::{null, null_mut};
    use std::io::{self, BufRead, Read, Write};
    use std::os::windows::io::AsRawHandle;
    use std::path::PathBuf;
    use std::process::Child;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree,
    };
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
        Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
        PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
        PAGE_WRITECOPY, VirtualQueryEx,
    };
    use windows_sys::Win32::System::Threading::OpenProcess;
    use zeroize::{Zeroize, Zeroizing};

    use crate::error::KeyError;
    use crate::model::MIN_PROCESS_READ_ACCESS;

    /// 进程枚举结果条目。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ProcessEntry {
        pub pid: u32,
        pub exe_name: String,
    }

    /// 进程内已加载模块定位信息。
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ModuleRegion {
        pub base_addr: usize,
        pub size: usize,
        pub module_path: PathBuf,
    }

    /// 进程已提交且可读的虚拟内存区域元数据。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct MemoryRegionInfo {
        pub base_addr: usize,
        pub region_size: usize,
    }

    /// Windows 内核句柄 RAII 包装，离开作用域时自动调用 `CloseHandle`。
    struct OwnedHandle(HANDLE);

    impl OwnedHandle {
        fn new(handle: HANDLE) -> Option<Self> {
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(handle))
            }
        }

        const fn as_raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: `self.0` 是经由 Win32 API 返回且已校验非空/非 `INVALID_HANDLE_VALUE` 的有效句柄，
                // 仅在 `OwnedHandle` 析构时释放一次。
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    /// `DPAPI` 输出缓冲区 `LocalFree` RAII 包装，析构前清零明文/密文缓冲。
    struct LocalAllocGuard {
        ptr: *mut u8,
        len: usize,
        zeroize_on_drop: bool,
    }

    impl LocalAllocGuard {
        const fn new(ptr: *mut u8, len: usize, zeroize_on_drop: bool) -> Self {
            Self {
                ptr,
                len,
                zeroize_on_drop,
            }
        }

        fn as_slice(&self) -> &[u8] {
            if self.ptr.is_null() || self.len == 0 {
                return &[];
            }
            // SAFETY: `self.ptr` 由 `CryptProtectData`/`CryptUnprotectData` 经 `LocalAlloc` 分配，
            // 有效长度为 `self.len` 字节，且在 `self` 生命周期内未被释放。
            unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    impl Drop for LocalAllocGuard {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                if self.zeroize_on_drop && self.len > 0 {
                    // SAFETY: `self.ptr` 指向至少 `self.len` 字节的可写 `LocalAlloc` 缓冲区，
                    // 在释放前显式清零以防密钥残留。
                    unsafe {
                        let slice = core::slice::from_raw_parts_mut(self.ptr, self.len);
                        slice.zeroize();
                    }
                }
                // SAFETY: `self.ptr` 为 Win32 `DPAPI` 分配的 `HLOCAL` 指针，析构时精确释放一次。
                unsafe {
                    let _ = LocalFree(self.ptr.cast::<c_void>() as HLOCAL);
                }
            }
        }
    }

    fn last_os_error_string() -> String {
        // SAFETY: `GetLastError` 读取当前线程最近一次 Win32 错误码，无指针参数。
        let code = unsafe { GetLastError() };
        std::io::Error::from_raw_os_error(code.cast_signed()).to_string()
    }

    fn utf16_z_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    /// 枚举当前系统中可执行文件名匹配 `target_exe`（不区分大小写）的所有进程。
    pub fn enumerate_processes_by_name(target_exe: &str) -> Result<Vec<ProcessEntry>, KeyError> {
        // SAFETY: `CreateToolhelp32Snapshot` 无外部指针参数，返回需由 `CloseHandle` 释放的快照句柄。
        let raw_snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        let Some(snap) = OwnedHandle::new(raw_snap) else {
            return Err(KeyError::Io {
                context: "CreateToolhelp32Snapshot(SNAPPROCESS) 失败".to_owned(),
                message: last_os_error_string(),
            });
        };

        // SAFETY: `PROCESSENTRY32W` 为纯 C POD 结构体，零初始化后立即填充合法的 `dwSize`。
        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap_or(0);

        // SAFETY: `snap` 为有效进程快照句柄，`&mut entry` 指向已设置 `dwSize` 的有效结构体。
        let first_ok = unsafe { Process32FirstW(snap.as_raw(), &raw mut entry) };
        if first_ok == 0 {
            return Ok(Vec::new());
        }

        let mut matches = Vec::new();
        loop {
            let exe_name = utf16_z_to_string(&entry.szExeFile);
            if exe_name.eq_ignore_ascii_case(target_exe) {
                matches.push(ProcessEntry {
                    pid: entry.th32ProcessID,
                    exe_name,
                });
            }
            // SAFETY: `snap` 与 `&mut entry` 在循环期间均有效。
            if unsafe { Process32NextW(snap.as_raw(), &raw mut entry) } == 0 {
                break;
            }
        }
        Ok(matches)
    }

    /// 使用 `CreateToolhelp32Snapshot` 在目标进程中定位指定模块（如 `Weixin.dll`）基址与路径。
    pub fn find_module_in_process(
        pid: u32,
        target_module: &str,
    ) -> Result<Option<ModuleRegion>, KeyError> {
        // SAFETY: `CreateToolhelp32Snapshot` 仅读取目标进程模块快照，返回句柄由 `OwnedHandle` 托管。
        let raw_snap =
            unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid) };
        let Some(snap) = OwnedHandle::new(raw_snap) else {
            return Err(KeyError::ModuleNotFound {
                pid,
                module_name: format!("{target_module}（快照失败: {}）", last_os_error_string()),
            });
        };

        // SAFETY: `MODULEENTRY32W` 为纯 C POD 结构体，零初始化后立即填充 `dwSize`。
        let mut entry: MODULEENTRY32W = unsafe { zeroed() };
        entry.dwSize = u32::try_from(size_of::<MODULEENTRY32W>()).unwrap_or(0);

        // SAFETY: `snap` 为有效模块快照句柄，`&mut entry` 有效且 `dwSize` 已初始化。
        if unsafe { Module32FirstW(snap.as_raw(), &raw mut entry) } == 0 {
            return Ok(None);
        }

        loop {
            let mod_name = utf16_z_to_string(&entry.szModule);
            if mod_name.eq_ignore_ascii_case(target_module) {
                let exe_path = utf16_z_to_string(&entry.szExePath);
                return Ok(Some(ModuleRegion {
                    base_addr: entry.modBaseAddr as usize,
                    size: usize::try_from(entry.modBaseSize).unwrap_or(0),
                    module_path: PathBuf::from(exe_path),
                }));
            }
            // SAFETY: `snap` 与 `&mut entry` 在循环期间均有效。
            if unsafe { Module32NextW(snap.as_raw(), &raw mut entry) } == 0 {
                break;
            }
        }
        Ok(None)
    }

    /// 严格受限为 `PROCESS_VM_READ | PROCESS_QUERY_INFORMATION`（`0x0410`）的只读进程读取器。
    pub struct ProcessMemoryReader {
        pid: u32,
        handle: OwnedHandle,
    }

    impl ProcessMemoryReader {
        /// 以最小只读权限 `MIN_PROCESS_READ_ACCESS`（`0x0410`）打开目标进程。
        pub fn open(pid: u32) -> Result<Self, KeyError> {
            const {
                assert!(MIN_PROCESS_READ_ACCESS == 0x0410);
            }
            // SAFETY: 显式且唯一传入 `MIN_PROCESS_READ_ACCESS`（`0x0410`，只读查询与读取），
            // 绝不申请写入、调试或全部控制权限；返回句柄立即交由 `OwnedHandle` 托管。
            let raw_handle = unsafe { OpenProcess(MIN_PROCESS_READ_ACCESS, 0, pid) };
            let Some(handle) = OwnedHandle::new(raw_handle) else {
                return Err(KeyError::ProcessOpenFailed {
                    pid,
                    detail: last_os_error_string(),
                });
            };
            Ok(Self { pid, handle })
        }

        /// 通过 `VirtualQueryEx` 枚举全部已提交且可读的用户态虚拟内存区间。
        pub fn query_readable_regions(&self) -> Vec<MemoryRegionInfo> {
            let mut regions = Vec::new();
            let mut addr: usize = 0;

            loop {
                // SAFETY: `MEMORY_BASIC_INFORMATION` 为纯 C POD 结构体。
                let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { zeroed() };
                // SAFETY: `self.handle` 为有效只读进程句柄，`&mut mbi` 尺寸与 `size_of` 匹配。
                let queried = unsafe {
                    VirtualQueryEx(
                        self.handle.as_raw(),
                        addr as *const c_void,
                        &raw mut mbi,
                        size_of::<MEMORY_BASIC_INFORMATION>(),
                    )
                };
                if queried == 0 {
                    break;
                }

                let base = mbi.BaseAddress as usize;
                let size = mbi.RegionSize;
                if size == 0 {
                    break;
                }

                if mbi.State == MEM_COMMIT && is_readable_protection(mbi.Protect) {
                    regions.push(MemoryRegionInfo {
                        base_addr: base,
                        region_size: size,
                    });
                }

                let Some(next_addr) = base.checked_add(size) else {
                    break;
                };
                if next_addr <= addr {
                    break;
                }
                addr = next_addr;
            }

            regions
        }

        /// 通过 `ReadProcessMemory` 只读复制指定区间字节。
        pub fn read_memory(&self, base_addr: usize, len: usize) -> Result<Vec<u8>, KeyError> {
            if len == 0 {
                return Ok(Vec::new());
            }
            let mut buf = vec![0_u8; len];
            let mut bytes_read: usize = 0;
            // SAFETY: `self.handle` 为有效进程句柄，`buf` 已预先分配精确 `len` 字节，
            // `ReadProcessMemory` 最多写入 `len` 字节并将实际读取字节数写入 `bytes_read`。
            let ok = unsafe {
                ReadProcessMemory(
                    self.handle.as_raw(),
                    base_addr as *const c_void,
                    buf.as_mut_ptr().cast::<c_void>(),
                    len,
                    &raw mut bytes_read,
                )
            };
            if ok == 0 {
                return Err(KeyError::Io {
                    context: format!("ReadProcessMemory(pid={}, addr=0x{base_addr:x})", self.pid),
                    message: last_os_error_string(),
                });
            }
            buf.truncate(bytes_read.min(len));
            Ok(buf)
        }
    }

    const fn is_readable_protection(protect: u32) -> bool {
        if (protect & PAGE_GUARD) != 0 || (protect & PAGE_NOACCESS) != 0 {
            return false;
        }
        let base_prot = protect & 0xff;
        matches!(
            base_prot,
            PAGE_READONLY
                | PAGE_READWRITE
                | PAGE_WRITECOPY
                | PAGE_EXECUTE_READ
                | PAGE_EXECUTE_READWRITE
                | PAGE_EXECUTE_WRITECOPY
        )
    }

    /// 使用 Windows `DPAPI`（`CurrentUser` 作用域 + `CRYPTPROTECT_UI_FORBIDDEN`）加密数据。
    pub fn dpapi_protect(plaintext: &[u8], entropy: Option<&[u8]>) -> Result<Vec<u8>, KeyError> {
        let in_len = u32::try_from(plaintext.len()).map_err(|_| KeyError::DpapiFailed {
            operation: "CryptProtectData",
            detail: "输入数据超过 u32 最大长度".to_owned(),
        })?;
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: in_len,
            pbData: plaintext.as_ptr().cast_mut(),
        };

        let entropy_blob = match entropy {
            Some(bytes) => {
                let ent_len = u32::try_from(bytes.len()).map_err(|_| KeyError::DpapiFailed {
                    operation: "CryptProtectData",
                    detail: "附加熵长度超过 u32 最大长度".to_owned(),
                })?;
                Some(CRYPT_INTEGER_BLOB {
                    cbData: ent_len,
                    pbData: bytes.as_ptr().cast_mut(),
                })
            }
            None => None,
        };
        let entropy_ptr = entropy_blob.as_ref().map_or(null(), core::ptr::from_ref);

        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };

        // SAFETY: `in_blob` 与可选 `entropy_ptr` 指向有效只读切片；
        // `CRYPTPROTECT_UI_FORBIDDEN` 禁用 UI 弹窗且默认使用当前用户（CurrentUser）作用域；
        // 输出的 `out_blob.pbData` 由 `LocalAllocGuard` 在作用域结束时释放。
        let ok = unsafe {
            CryptProtectData(
                &raw const in_blob,
                null(),
                entropy_ptr,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &raw mut out_blob,
            )
        };
        if ok == 0 {
            return Err(KeyError::DpapiFailed {
                operation: "CryptProtectData",
                detail: last_os_error_string(),
            });
        }

        let guard = LocalAllocGuard::new(
            out_blob.pbData,
            usize::try_from(out_blob.cbData).unwrap_or(0),
            false,
        );
        Ok(guard.as_slice().to_vec())
    }

    /// 使用 Windows `DPAPI`（`CRYPTPROTECT_UI_FORBIDDEN`）解密数据，输出包装在 `Zeroizing` 中。
    pub fn dpapi_unprotect(
        ciphertext: &[u8],
        entropy: Option<&[u8]>,
    ) -> Result<Zeroizing<Vec<u8>>, KeyError> {
        let in_len = u32::try_from(ciphertext.len()).map_err(|_| KeyError::DpapiFailed {
            operation: "CryptUnprotectData",
            detail: "密文超过 u32 最大长度".to_owned(),
        })?;
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: in_len,
            pbData: ciphertext.as_ptr().cast_mut(),
        };

        let entropy_blob = match entropy {
            Some(bytes) => {
                let ent_len = u32::try_from(bytes.len()).map_err(|_| KeyError::DpapiFailed {
                    operation: "CryptUnprotectData",
                    detail: "附加熵长度超过 u32 最大长度".to_owned(),
                })?;
                Some(CRYPT_INTEGER_BLOB {
                    cbData: ent_len,
                    pbData: bytes.as_ptr().cast_mut(),
                })
            }
            None => None,
        };
        let entropy_ptr = entropy_blob.as_ref().map_or(null(), core::ptr::from_ref);

        let mut out_blob = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };

        // SAFETY: `in_blob` 与可选 `entropy_ptr` 指向有效只读切片；
        // `ppszDataDescr` 为 `null_mut()` 以避免额外描述字符串分配；
        // 输出的明文缓冲由 `LocalAllocGuard` 在拷贝后自动清零并调用 `LocalFree` 释放。
        let ok = unsafe {
            CryptUnprotectData(
                &raw const in_blob,
                null_mut(),
                entropy_ptr,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &raw mut out_blob,
            )
        };
        if ok == 0 {
            return Err(KeyError::DpapiFailed {
                operation: "CryptUnprotectData",
                detail: last_os_error_string(),
            });
        }

        let guard = LocalAllocGuard::new(
            out_blob.pbData,
            usize::try_from(out_blob.cbData).unwrap_or(0),
            true,
        );
        Ok(Zeroizing::new(guard.as_slice().to_vec()))
    }

    /// 将外部 `KeyProvider` 子进程及其全部后代进程绑入 Windows Job Object，
    /// 超时或作用域结束时统一终结进程树，防止后代继续持有 `stdout`/`stderr` 管道导致挂起。
    pub struct ProcessTreeJob {
        handle: OwnedHandle,
    }

    impl ProcessTreeJob {
        /// 创建配置了 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` 的匿名 Job Object，并尝试绑定 `child`。
        #[must_use]
        pub fn try_attach(child: &Child) -> Option<Self> {
            // SAFETY: `CreateJobObjectW` 传空安全属性与空名称创建匿名内核 Job 句柄，立即交由 `OwnedHandle` 托管。
            let raw_job = unsafe { CreateJobObjectW(null(), null()) };
            let job = OwnedHandle::new(raw_job)?;

            // SAFETY: `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` 为纯 C POD 结构体，零初始化后设置有效标志位。
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let info_len = u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).ok()?;

            // SAFETY: `job` 为有效 Job 句柄，`&raw const info` 尺寸与 `info_len` 一致。
            let set_ok = unsafe {
                SetInformationJobObject(
                    job.as_raw(),
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast::<c_void>(),
                    info_len,
                )
            };
            if set_ok == 0 {
                return None;
            }

            let child_handle = child.as_raw_handle() as HANDLE;
            if child_handle.is_null() || child_handle == INVALID_HANDLE_VALUE {
                return None;
            }
            // SAFETY: `job` 与 `child_handle` 均有效；若当前宿主位于不支持嵌套的旧环境中失败，返回 `None` 优雅降级。
            let assigned = unsafe { AssignProcessToJobObject(job.as_raw(), child_handle) };
            if assigned == 0 {
                return None;
            }

            Some(Self { handle: job })
        }

        /// 立即终止 Job Object 内所有进程（含外部子进程及其派生的全部孙进程）。
        pub fn terminate(&self) {
            // SAFETY: `self.handle` 为有效 Job Object 句柄，触发退出码 `1` 的同步终结。
            unsafe {
                let _ = TerminateJobObject(self.handle.as_raw(), 1);
            }
        }
    }

    struct ConsoleEchoGuard {
        handle: HANDLE,
        original_mode: u32,
    }

    impl ConsoleEchoGuard {
        fn disable_echo() -> Option<Self> {
            // SAFETY: `GetStdHandle(STD_INPUT_HANDLE)` 返回标准句柄或 `INVALID_HANDLE_VALUE`。
            let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut mode: u32 = 0;
            // SAFETY: 若当前标准输入非交互式控制台，则 `GetConsoleMode` 返回 0；仅对控制台句柄操作。
            let is_console = unsafe { GetConsoleMode(handle, &raw mut mode) } != 0;
            if !is_console {
                return None;
            }
            if (mode & ENABLE_ECHO_INPUT) != 0 {
                let no_echo = mode & !ENABLE_ECHO_INPUT;
                // SAFETY: `handle` 已确认为有效控制台输入句柄，禁用回显并由 `Drop` 恢复。
                let _ = unsafe { SetConsoleMode(handle, no_echo) };
            }
            Some(Self {
                handle,
                original_mode: mode,
            })
        }
    }

    impl Drop for ConsoleEchoGuard {
        fn drop(&mut self) {
            // SAFETY: `self.handle` 为有效控制台输入句柄，恢复禁用前记录的 `original_mode`。
            unsafe {
                let _ = SetConsoleMode(self.handle, self.original_mode);
            }
        }
    }

    const MAX_STDIN_SECRET_BYTES: usize = 1024 * 1024;

    /// 从标准输入安全读取单行密钥：交互式终端关闭回显，管道输入静默读取至首行结束。
    pub fn read_secret_line_from_stdin(prompt: &str) -> Result<Zeroizing<String>, KeyError> {
        let echo_guard = ConsoleEchoGuard::disable_echo();
        if echo_guard.is_some() && !prompt.is_empty() {
            eprint!("{prompt}");
            let _ = io::stderr().flush();
        }

        let mut buf = Zeroizing::new(String::new());
        let read_res = io::stdin().lock().read_line(&mut buf);
        if echo_guard.is_some() {
            eprintln!();
        }
        let n = read_res.map_err(|err| KeyError::io("从标准输入读取密钥失败", &err))?;
        if n == 0 {
            return Err(KeyError::MissingKey {
                detail: "标准输入未提供任何密钥内容（EOF）".to_owned(),
            });
        }
        while buf.ends_with(['\r', '\n']) {
            buf.pop();
        }
        if buf.trim().is_empty() {
            return Err(KeyError::MissingKey {
                detail: "标准输入提供的密钥内容为空".to_owned(),
            });
        }
        Ok(buf)
    }

    /// 从标准输入安全读取完整文本（如 `KeySet` JSON，限 1 MiB）：交互终端关闭回显并读取至 EOF。
    pub fn read_secret_all_from_stdin(prompt: &str) -> Result<Zeroizing<String>, KeyError> {
        let echo_guard = ConsoleEchoGuard::disable_echo();
        if echo_guard.is_some() && !prompt.is_empty() {
            eprint!("{prompt}");
            let _ = io::stderr().flush();
        }

        let mut bytes = Zeroizing::new(Vec::new());
        let read_res = io::stdin()
            .lock()
            .take(u64::try_from(MAX_STDIN_SECRET_BYTES + 1).unwrap_or(1024 * 1024 + 1))
            .read_to_end(&mut bytes);
        if echo_guard.is_some() {
            eprintln!();
        }
        read_res.map_err(|err| KeyError::io("从标准输入读取 KeySet JSON 失败", &err))?;
        if bytes.len() > MAX_STDIN_SECRET_BYTES {
            return Err(KeyError::InvalidKeyFormat {
                detail: format!("标准输入 KeySet JSON 超过最大限制 {MAX_STDIN_SECRET_BYTES} 字节"),
            });
        }

        let raw_vec = core::mem::take(&mut *bytes);
        let text = Zeroizing::new(String::from_utf8(raw_vec).map_err(|_| KeyError::InvalidKeyFormat {
            detail: "标准输入 KeySet 内容不是合法 UTF-8".to_owned(),
        })?);
        if text.trim().is_empty() {
            return Err(KeyError::MissingKey {
                detail: "标准输入未提供任何 KeySet JSON 内容".to_owned(),
            });
        }
        Ok(text)
    }
}

#[cfg(not(windows))]
mod platform {
    use std::io::{self, BufRead, Read, Write};
    use std::path::PathBuf;
    use std::process::Child;

    use zeroize::Zeroizing;

    use crate::error::KeyError;

    const MAX_STDIN_SECRET_BYTES: usize = 1024 * 1024;

    pub struct ProcessTreeJob;

    impl ProcessTreeJob {
        #[must_use]
        pub fn try_attach(_child: &Child) -> Option<Self> {
            None
        }

        pub fn terminate(&self) {}
    }

    pub fn read_secret_line_from_stdin(prompt: &str) -> Result<Zeroizing<String>, KeyError> {
        if !prompt.is_empty() && io::IsTerminal::is_terminal(&io::stdin()) {
            eprint!("{prompt}");
            let _ = io::stderr().flush();
        }
        let mut buf = Zeroizing::new(String::new());
        let n = io::stdin()
            .lock()
            .read_line(&mut buf)
            .map_err(|err| KeyError::io("从标准输入读取密钥失败", &err))?;
        if n == 0 {
            return Err(KeyError::MissingKey {
                detail: "标准输入未提供任何密钥内容（EOF）".to_owned(),
            });
        }
        while buf.ends_with(['\r', '\n']) {
            buf.pop();
        }
        if buf.trim().is_empty() {
            return Err(KeyError::MissingKey {
                detail: "标准输入提供的密钥内容为空".to_owned(),
            });
        }
        Ok(buf)
    }

    pub fn read_secret_all_from_stdin(prompt: &str) -> Result<Zeroizing<String>, KeyError> {
        if !prompt.is_empty() && io::IsTerminal::is_terminal(&io::stdin()) {
            eprint!("{prompt}");
            let _ = io::stderr().flush();
        }
        let mut bytes = Zeroizing::new(Vec::new());
        io::stdin()
            .lock()
            .take(u64::try_from(MAX_STDIN_SECRET_BYTES + 1).unwrap_or(1024 * 1024 + 1))
            .read_to_end(&mut bytes)
            .map_err(|err| KeyError::io("从标准输入读取 KeySet JSON 失败", &err))?;
        if bytes.len() > MAX_STDIN_SECRET_BYTES {
            return Err(KeyError::InvalidKeyFormat {
                detail: format!("标准输入 KeySet JSON 超过最大限制 {MAX_STDIN_SECRET_BYTES} 字节"),
            });
        }
        let raw_vec = core::mem::take(&mut *bytes);
        let text = Zeroizing::new(String::from_utf8(raw_vec).map_err(|_| KeyError::InvalidKeyFormat {
            detail: "标准输入 KeySet 内容不是合法 UTF-8".to_owned(),
        })?);
        if text.trim().is_empty() {
            return Err(KeyError::MissingKey {
                detail: "标准输入未提供任何 KeySet JSON 内容".to_owned(),
            });
        }
        Ok(text)
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ProcessEntry {
        pub pid: u32,
        pub exe_name: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ModuleRegion {
        pub base_addr: usize,
        pub size: usize,
        pub module_path: PathBuf,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct MemoryRegionInfo {
        pub base_addr: usize,
        pub region_size: usize,
    }

    pub struct ProcessMemoryReader;

    impl ProcessMemoryReader {
        pub fn open(_pid: u32) -> Result<Self, KeyError> {
            Err(KeyError::UnsupportedPlatform {
                feature: "Win32 OpenProcess",
            })
        }

        pub fn query_readable_regions(&self) -> Vec<MemoryRegionInfo> {
            Vec::new()
        }

        pub fn read_memory(&self, _base_addr: usize, _len: usize) -> Result<Vec<u8>, KeyError> {
            Err(KeyError::UnsupportedPlatform {
                feature: "Win32 ReadProcessMemory",
            })
        }
    }

    pub fn enumerate_processes_by_name(_target_exe: &str) -> Result<Vec<ProcessEntry>, KeyError> {
        Err(KeyError::UnsupportedPlatform {
            feature: "Win32 ToolHelp 进程枚举",
        })
    }

    pub fn find_module_in_process(
        _pid: u32,
        _target_module: &str,
    ) -> Result<Option<ModuleRegion>, KeyError> {
        Err(KeyError::UnsupportedPlatform {
            feature: "Win32 ToolHelp 模块定位",
        })
    }

    pub fn dpapi_protect(_plaintext: &[u8], _entropy: Option<&[u8]>) -> Result<Vec<u8>, KeyError> {
        Err(KeyError::UnsupportedPlatform {
            feature: "Windows DPAPI",
        })
    }

    pub fn dpapi_unprotect(
        _ciphertext: &[u8],
        _entropy: Option<&[u8]>,
    ) -> Result<Zeroizing<Vec<u8>>, KeyError> {
        Err(KeyError::UnsupportedPlatform {
            feature: "Windows DPAPI",
        })
    }
}

pub use platform::{
    ProcessMemoryReader, ProcessTreeJob, dpapi_protect, dpapi_unprotect,
    enumerate_processes_by_name, find_module_in_process, read_secret_all_from_stdin,
    read_secret_line_from_stdin,
};
