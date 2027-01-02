// LetRecovery © 2026-present LetRecovery Team (Cloud-PE Dev.)。许可证：Apache 2.0 加附加条款，见 LICENSE。
//! 卷影副本（VSS）：一个分区在某一刻的只读副本。备份正在使用的系统时从它读，不用重启。
//!
//! 用微软的 `IVssBackupComponents`（`vssapi.dll`）。这个接口只有 C++ 头文件，没有类型库，所以按虚函数表的次序调用；
//! 次序照 Windows SDK 的 `vsbackup.h`。做的是**非持久**的副本：接口对象一释放，系统就把它删掉，程序中途被结束
//! 也不会留下占空间的副本。
//!
//! 先按完整的流程做，让各个“写入器”（注册表、系统状态、数据库）把内存里的内容写到硬盘上；做不了再不带写入器做
//! 一次，那样得到的和突然断电时硬盘上的内容一样，Windows 启动时会自己恢复。两种都不行时由调用的一方改用别的办法
//! （重启到 PE 里备份）：精简过的系统没有这个服务、剩余空间不够、有的安全软件会拦，都做不了。
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::core::{s, w, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

/// 一步最多等这么久。正常几秒到几十秒
const LIMIT: Duration = Duration::from_secs(300);
/// 别的程序正在做副本时，隔多久再试、试几次
const BUSY_WAIT: Duration = Duration::from_secs(10);
const BUSY_TRIES: u32 = 6;

const SNAPSHOT_SET_IN_PROGRESS: u32 = 0x8004_2316;
const ASYNC_PENDING: u32 = 0x0004_2309;
const ASYNC_FINISHED: u32 = 0x0004_230A;

/// `VSS_CTX_BACKUP`：带写入器；`VSS_CTX_FILE_SHARE_BACKUP`：不带。两种都不持久，随对象释放删除
const WITH_WRITERS: i32 = 0;
const WITHOUT_WRITERS: i32 = 0x10;
/// `VSS_BT_COPY`：只是复制一份，不影响别的备份软件的增量记录
const COPY_BACKUP: i32 = 5;

/// 虚函数表里的位置
mod slot {
    pub const RELEASE: usize = 2;
    pub const INITIALIZE: usize = 5;
    pub const SET_STATE: usize = 6;
    pub const GATHER_METADATA: usize = 9;
    pub const PREPARE: usize = 14;
    pub const ABORT: usize = 15;
    pub const COMPLETE: usize = 27;
    pub const SET_CONTEXT: usize = 35;
    pub const START_SET: usize = 36;
    pub const ADD_VOLUME: usize = 37;
    pub const DO_SET: usize = 38;
    pub const PROPERTIES: usize = 42;
    pub const SUPPORTED: usize = 44;
    /// `IVssAsync`
    pub const ASYNC_CANCEL: usize = 3;
    pub const ASYNC_STATUS: usize = 5;
}

/// `VSS_SNAPSHOT_PROP`
#[repr(C)]
struct Properties {
    id: GUID,
    set: GUID,
    count: i32,
    device: *mut u16,
    original_volume: *mut u16,
    originating_machine: *mut u16,
    service_machine: *mut u16,
    exposed_name: *mut u16,
    exposed_path: *mut u16,
    provider: GUID,
    attributes: i32,
    created: i64,
    status: i32,
}

type Object = *mut c_void;
type Plain = unsafe extern "system" fn(Object) -> HRESULT;
type Release = unsafe extern "system" fn(Object) -> u32;
type Text = unsafe extern "system" fn(Object, *const u16) -> HRESULT;
type State = unsafe extern "system" fn(Object, u8, u8, i32, u8) -> HRESULT;
type Starts = unsafe extern "system" fn(Object, *mut Object) -> HRESULT;
type Context = unsafe extern "system" fn(Object, i32) -> HRESULT;
type NewSet = unsafe extern "system" fn(Object, *mut GUID) -> HRESULT;
type AddVolume = unsafe extern "system" fn(Object, *const u16, GUID, *mut GUID) -> HRESULT;
type GetProperties = unsafe extern "system" fn(Object, GUID, *mut Properties) -> HRESULT;
type Supported = unsafe extern "system" fn(Object, GUID, *const u16, *mut i32) -> HRESULT;
type Status = unsafe extern "system" fn(Object, *mut HRESULT, *mut i32) -> HRESULT;
type Create = unsafe extern "system" fn(*mut Object) -> HRESULT;
type FreeProperties = unsafe extern "system" fn(*mut Properties);

/// 取一个虚函数。
///
/// # Safety
/// `object` 必须是活着的 COM 对象，`T` 必须是它第 `index` 个方法的类型。
unsafe fn method<T: Copy>(object: Object, index: usize) -> T {
    let table = *(object as *const *const *const c_void);
    std::mem::transmute_copy(&*table.add(index))
}

/// 为什么做不了
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unavailable {
    Cancelled,
    /// 原因，写进日志
    Failed(String),
}

fn failed(step: &str, code: HRESULT) -> Unavailable {
    // 常见的几种直接写明，看日志的人不用再去查
    let known = match code.0 as u32 {
        0x8004_2316 => "another snapshot is being created",
        0x8004_231F => "not enough free space for the snapshot",
        0x8004_230C => "the volume does not support snapshots",
        0x8004_2306 | 0x8004_230F => "the snapshot provider failed",
        0x8004_2313 | 0x8004_2314 => "the volume was too busy",
        0x8007_0005 => "access denied",
        0x8007_0422 => "the Volume Shadow Copy service is disabled",
        0x8007_0424 | 0x8004_0154 => "the Volume Shadow Copy service is not installed",
        0x8000_4001 => "not implemented by this system",
        _ => "",
    };
    Unavailable::Failed(
        format!("{step}: 0x{:08X} {known}", code.0)
            .trim_end()
            .to_owned(),
    )
}

fn check(step: &str, code: HRESULT) -> Result<(), Unavailable> {
    if code.is_ok() {
        Ok(())
    } else {
        Err(failed(step, code))
    }
}

/// 释放 COM 对象
struct Owned(Object);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from the API with one reference that is released here once.
            unsafe { method::<Release>(self.0, slot::RELEASE)(self.0) };
        }
    }
}

/// 在这个线程上用 COM；别的地方已经按另一种方式初始化过时照常能用，只是不归我们收尾
struct Com(bool);

impl Com {
    fn start() -> Com {
        // SAFETY: balanced by the CoUninitialize in drop, on the same thread.
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: this thread initialised COM in `start`.
            unsafe { CoUninitialize() };
        }
    }
}

struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: loaded in `take`; every object from it has been released by then.
        let _ = unsafe { FreeLibrary(self.0) };
    }
}

/// 做好的副本。字段按声明的次序释放：先接口对象（系统随即删除副本），再动态库，最后 COM。
/// 要在做副本的那个线程上释放
pub struct Snapshot {
    components: Owned,
    _library: Library,
    _com: Com,
    root: String,
    writers: bool,
}

impl Snapshot {
    /// 给一个分区做副本。`volume` 是以反斜杠结尾的卷路径（`\\\\?\\Volume{…}\\`）。
    /// 要管理员权限；会等到做好为止，`cancel` 变成 true 时尽快停下
    pub fn take(volume: &str, cancel: &AtomicBool) -> Result<Snapshot, Unavailable> {
        let com = Com::start();
        // SAFETY: a system DLL, loaded from System32 only.
        let library =
            unsafe { LoadLibraryExW(w!("vssapi.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                .map(Library)
                .map_err(|error| failed("load vssapi.dll", error.code()))?;
        let volume: Vec<u16> = volume.encode_utf16().chain([0]).collect();
        let mut reasons = Vec::new();
        for writers in [true, false] {
            let mut tries = 0;
            let result = loop {
                tries += 1;
                match attempt(&library, &volume, writers, cancel) {
                    Err((_, code)) if code == SNAPSHOT_SET_IN_PROGRESS && tries < BUSY_TRIES => {
                        log::info!("[VSS] 别的程序正在做快照，稍后再试（第 {tries} 次）");
                        pause(BUSY_WAIT, cancel)?;
                    }
                    other => break other,
                }
            };
            match result {
                Ok((components, device)) => {
                    log::info!("[VSS] 快照已就绪: {device}，写入器: {writers}");
                    return Ok(Snapshot {
                        components,
                        _library: library,
                        _com: com,
                        root: format!("{device}\\"),
                        writers,
                    });
                }
                Err((Unavailable::Cancelled, _)) => return Err(Unavailable::Cancelled),
                Err((Unavailable::Failed(reason), _)) => {
                    log::warn!("[VSS] 快照失败（写入器: {writers}）: {reason}");
                    reasons.push(reason);
                }
            }
        }
        Err(Unavailable::Failed(reasons.join("; ")))
    }

    /// 副本的根目录，以反斜杠结尾
    pub fn root(&self) -> &str {
        &self.root
    }

    /// 副本还在不在。备份时间很长、C 盘又快满时，系统会把它提前删掉
    pub fn alive(&self) -> bool {
        still_there(&self.root)
    }
}

/// 副本的根目录还读得到
pub fn still_there(root: &str) -> bool {
    std::fs::read_dir(root).is_ok_and(|mut entries| entries.next().is_some_and(|e| e.is_ok()))
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        if self.writers {
            // 告诉写入器已经用完；失败也没关系，释放对象时系统照样收尾
            let object = self.components.0;
            let mut waiting = std::ptr::null_mut();
            // SAFETY: a live object and the method at its documented position.
            let code = unsafe { method::<Starts>(object, slot::COMPLETE)(object, &mut waiting) };
            if code.is_ok() {
                let _ = finish("BackupComplete", waiting, &AtomicBool::new(false));
            }
        }
        log::info!("[VSS] 释放快照");
    }
}

fn pause(time: Duration, cancel: &AtomicBool) -> Result<(), Unavailable> {
    let start = Instant::now();
    while start.elapsed() < time {
        if cancel.load(Ordering::SeqCst) {
            return Err(Unavailable::Cancelled);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// 等一个异步的步骤做完
fn finish(step: &str, waiting: Object, cancel: &AtomicBool) -> Result<(), Unavailable> {
    let waiting = Owned(waiting);
    if waiting.0.is_null() {
        return Err(Unavailable::Failed(format!("{step}: nothing to wait for")));
    }
    let start = Instant::now();
    loop {
        let (mut status, mut reserved) = (HRESULT(0), 0);
        // SAFETY: a live IVssAsync; both out parameters outlive the call.
        let asked = unsafe {
            let ask = method::<Status>(waiting.0, slot::ASYNC_STATUS);
            ask(waiting.0, &mut status, &mut reserved)
        };
        check(step, asked)?;
        match status.0 as u32 {
            ASYNC_FINISHED => return Ok(()),
            ASYNC_PENDING => {}
            _ => return Err(failed(step, status)),
        }
        let stop = cancel.load(Ordering::SeqCst);
        if stop || start.elapsed() > LIMIT {
            // SAFETY: as above.
            let _ = unsafe { method::<Plain>(waiting.0, slot::ASYNC_CANCEL)(waiting.0) };
            return Err(if stop {
                Unavailable::Cancelled
            } else {
                Unavailable::Failed(format!("{step}: no answer"))
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 做一次；失败时带上错误代码，用来判断要不要再试
fn attempt(
    library: &Library,
    volume: &[u16],
    writers: bool,
    cancel: &AtomicBool,
) -> Result<(Owned, String), (Unavailable, u32)> {
    let mut last = 0;
    let mut step = |name: &str, code: HRESULT| {
        last = code.0 as u32;
        check(name, code)
    };
    let result = (|| {
        // SAFETY: every call below goes through the documented position in the interface's table
        // with the documented parameter types; out parameters live until the call returns.
        unsafe {
            // 新系统里是带 Internal 的名字；SDK 的头文件也是转到它
            let create = GetProcAddress(library.0, s!("CreateVssBackupComponentsInternal"))
                .ok_or_else(|| Unavailable::Failed("vssapi.dll is too old".into()))?;
            let create: Create = std::mem::transmute(create);
            let mut object = std::ptr::null_mut();
            step("CreateVssBackupComponents", create(&mut object))?;
            let object = Owned(object);
            let it = object.0;
            let wait = |name: &str, index: usize| -> Result<(), Unavailable> {
                let mut waiting = std::ptr::null_mut();
                check(name, method::<Starts>(it, index)(it, &mut waiting))?;
                finish(name, waiting, cancel)
            };
            let none = PCWSTR::null().0;
            step(
                "InitializeForBackup",
                method::<Text>(it, slot::INITIALIZE)(it, none),
            )?;
            let context = if writers {
                WITH_WRITERS
            } else {
                WITHOUT_WRITERS
            };
            step(
                "SetContext",
                method::<Context>(it, slot::SET_CONTEXT)(it, context),
            )?;
            // 不挑组件、包括启动需要的系统状态、只是复制一份、没有只备份一部分的文件
            let state = method::<State>(it, slot::SET_STATE);
            step("SetBackupState", state(it, 0, 1, COPY_BACKUP, 0))?;
            if writers {
                wait("GatherWriterMetadata", slot::GATHER_METADATA)?;
            }
            let (any, mut supported) = (GUID::zeroed(), 0);
            let ask = method::<Supported>(it, slot::SUPPORTED);
            step(
                "IsVolumeSupported",
                ask(it, any, volume.as_ptr(), &mut supported),
            )?;
            if supported == 0 {
                return Err(Unavailable::Failed(
                    "the volume does not support snapshots".into(),
                ));
            }
            let mut set = GUID::zeroed();
            step(
                "StartSnapshotSet",
                method::<NewSet>(it, slot::START_SET)(it, &mut set),
            )?;
            let mut id = GUID::zeroed();
            let add = method::<AddVolume>(it, slot::ADD_VOLUME);
            let made =
                step("AddToSnapshotSet", add(it, volume.as_ptr(), any, &mut id)).and_then(|()| {
                    if writers {
                        wait("PrepareForBackup", slot::PREPARE)?;
                    }
                    wait("DoSnapshotSet", slot::DO_SET)
                });
            if let Err(error) = made {
                let _ = method::<Plain>(it, slot::ABORT)(it);
                return Err(error);
            }
            let device = device_of(library, it, id, &mut step)?;
            Ok((object, device))
        }
    })();
    result.map_err(|error| (error, last))
}

/// 副本在系统里的路径（`\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy12`）
unsafe fn device_of(
    library: &Library,
    components: Object,
    id: GUID,
    step: &mut dyn FnMut(&str, HRESULT) -> Result<(), Unavailable>,
) -> Result<String, Unavailable> {
    let mut properties: Properties = std::mem::zeroed();
    let get = method::<GetProperties>(components, slot::PROPERTIES);
    step(
        "GetSnapshotProperties",
        get(components, id, &mut properties),
    )?;
    let device = if properties.device.is_null() {
        String::new()
    } else {
        PCWSTR(properties.device).to_string().unwrap_or_default()
    };
    if let Some(free) = GetProcAddress(library.0, s!("VssFreeSnapshotPropertiesInternal")) {
        let free: FreeProperties = std::mem::transmute(free);
        free(&mut properties);
    }
    if device.is_empty() {
        return Err(Unavailable::Failed("the snapshot has no device".into()));
    }
    Ok(device)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 能做的环境里（管理员、没有停用服务），副本里看得到整个 Windows，正在用的注册表文件也读得了；
    /// 做不了的环境里要给出原因，不能卡住
    #[test]
    #[ignore = "creates a real shadow copy of C:; run explicitly on an elevated test host"]
    fn a_snapshot_shows_the_whole_volume_or_says_why_not() {
        let Ok(identity) = crate::windows_storage::stable_volume_identity('C') else {
            return;
        };
        let extent = identity.extent;
        let Ok(volume) = crate::windows_storage::volume_guid_path_for_partition(
            extent.disk_number,
            extent.offset_bytes,
        ) else {
            return;
        };
        match Snapshot::take(&volume, &AtomicBool::new(false)) {
            Ok(snapshot) => {
                assert!(snapshot.alive());
                let root = std::path::Path::new(snapshot.root());
                let hive = root.join(r"Windows\System32\config\SOFTWARE");
                assert!(std::fs::File::open(hive).is_ok(), "{}", snapshot.root());
                let gone = snapshot.root().to_owned();
                drop(snapshot);
                assert!(!still_there(&gone), "{gone}");
            }
            Err(Unavailable::Failed(reason)) => {
                assert!(!reason.is_empty());
                eprintln!("no snapshot here: {reason}");
            }
            Err(Unavailable::Cancelled) => panic!("nobody cancelled"),
        }
    }

    /// 配合 `工具/vss/` 里照 SDK 头文件编出来的假 `vssapi.dll`：每个方法的位置、参数和先后次序都要对
    #[test]
    #[ignore = "needs the stand-in vssapi.dll, see 工具/vss"]
    fn the_calls_reach_the_right_methods() {
        let volume = std::env::var("VSS_FAKE_ROOT").unwrap() + "\\";
        let cancel = AtomicBool::new(std::env::var_os("VSS_FAKE_CANCEL").is_some());
        match Snapshot::take(&volume, &cancel) {
            Ok(snapshot) => println!("taken {} alive {}", snapshot.root(), snapshot.alive()),
            Err(reason) => println!("none {reason:?}"),
        }
    }

    #[test]
    fn the_layout_matches_the_sdk() {
        assert_eq!(std::mem::size_of::<Properties>(), 128);
        assert_eq!(std::mem::offset_of!(Properties, device), 40);
        assert_eq!(std::mem::offset_of!(Properties, provider), 88);
    }
}
