use std::fmt::Display;
use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use serde::Deserialize;
use tokio::sync::mpsc;

use crate::log_debug;

pub const DATA_POLLING_INTERVAL_MS: u64 = 100;
pub const MAX_CONSECUTIVE_READ_FAILURES: u32 = 10;

#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub enum MemoryEvent {
    StatusChanged(OsuStatus),
    BeatmapChanged(Option<BeatmapData>),
    ProfileChanged(Option<UserProfile>),
}

#[derive(Debug)]
#[allow(dead_code)]
pub enum MemoryError {
    ReadFailed(String),
    InitFailed(String),
    UnsupportedVersion(String),
    InvalidString,
    ProcessNotFound,
    PatternNotFound,
    AccessDenied,
    IoError(io::Error),
}

impl std::fmt::Display for MemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            MemoryError::ReadFailed(msg) => write!(f, "Failed to read memory: {}", msg),
            MemoryError::InitFailed(msg) => write!(f, "Failed to start reader: {}", msg),
            MemoryError::UnsupportedVersion(version) => {
                write!(f, "osu!lazer {} is not supported yet", version)
            }
            MemoryError::InvalidString => write!(f, "Invalid string data"),
            MemoryError::ProcessNotFound => write!(f, "Process not found"),
            MemoryError::PatternNotFound => write!(f, "Pattern not found in memory"),
            MemoryError::AccessDenied => write!(f, "Access denied to process"),
            MemoryError::IoError(e) => write!(f, "IO error: {}", e),
        }
    }
}

impl std::error::Error for MemoryError {}

impl From<io::Error> for MemoryError {
    fn from(e: io::Error) -> Self {
        MemoryError::IoError(e)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsuClient {
    Stable,
    Lazer,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum OsuStatus {
    #[default]
    Disconnected,
    Scanning,
    Initializing,
    Connected(String),
    Unsupported(String),
}

impl Display for OsuStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OsuStatus::Disconnected => write!(f, "Disconnected"),
            OsuStatus::Scanning => write!(f, "Scanning..."),
            OsuStatus::Initializing => write!(f, "Initializing..."),
            OsuStatus::Connected(s) => write!(f, "{}", s),
            OsuStatus::Unsupported(s) => write!(f, "{} not supported yet", s),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BeatmapStatus {
    Unknown,
    NotSubmitted,
    Wip,
    Pending,
    Ranked,
    Approved,
    Qualified,
    Loved,
    Graveyard,
    StablePending,
}

impl Display for BeatmapStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BeatmapStatus::Unknown => write!(f, "Unknown"),
            BeatmapStatus::NotSubmitted => write!(f, "Local/Not Submitted"),
            BeatmapStatus::Wip => write!(f, "WIP"),
            BeatmapStatus::Pending => write!(f, "Pending"),
            BeatmapStatus::Ranked => write!(f, "Ranked"),
            BeatmapStatus::Approved => write!(f, "Approved"),
            BeatmapStatus::Qualified => write!(f, "Qualified"),
            BeatmapStatus::Loved => write!(f, "Loved"),
            BeatmapStatus::Graveyard => write!(f, "Graveyard"),
            BeatmapStatus::StablePending => write!(f, "Pending/Graveyard"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UserProfile {
    pub username: String,
    pub rank: u32, // 0 when unranked
    pub pp: f64,
    pub accuracy: f64,
    pub play_count: u32,
    pub level: u32,
}

// .NET decimal (96-bit integer scaled down by a power of ten)
pub fn decimal_to_f64(flags: u32, hi: u32, lo: u64) -> f64 {
    let scale = (flags >> 16) & 0xff;
    let magnitude = f64::from(hi) * 2f64.powi(64) + lo as f64;
    let value = magnitude / 10f64.powi(scale as i32);

    if flags & 0x8000_0000 == 0 {
        value
    } else {
        -value
    }
}

#[derive(Debug, Clone, Default)]
pub struct OsuSnapshot {
    pub beatmap: Option<BeatmapData>,
    pub profile: Option<UserProfile>,
}

// what the game shows right now, events only tell the gui that it changed
static SNAPSHOT: Mutex<OsuSnapshot> = Mutex::new(OsuSnapshot {
    beatmap: None,
    profile: None,
});

fn snapshot() -> MutexGuard<'static, OsuSnapshot> {
    SNAPSHOT.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn current_snapshot() -> OsuSnapshot {
    snapshot().clone()
}

pub async fn publish_beatmap(beatmap: Option<BeatmapData>, tx: &mpsc::Sender<MemoryEvent>) {
    {
        let mut snapshot = snapshot();
        if snapshot.beatmap == beatmap {
            return;
        }
        snapshot.beatmap.clone_from(&beatmap);
    }

    let _ = tx.send(MemoryEvent::BeatmapChanged(beatmap)).await;
}

pub async fn publish_profile(profile: Option<UserProfile>, tx: &mpsc::Sender<MemoryEvent>) {
    {
        let mut snapshot = snapshot();
        if snapshot.profile == profile {
            return;
        }
        snapshot.profile.clone_from(&profile);
    }

    let _ = tx.send(MemoryEvent::ProfileChanged(profile)).await;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GameState {
    #[default]
    Idle,
    SongSelect,
    Playing,
    Results,
    Editing,
}

impl GameState {
    pub fn from_stable_status(status: u32) -> Self {
        match status {
            1 => GameState::Editing,
            2 => GameState::Playing,
            4 | 5 | 13 => GameState::SongSelect,
            7 | 14 | 17 | 18 => GameState::Results,
            _ => GameState::Idle,
        }
    }
}

// ignore rulesets outside official ones
pub fn known_ruleset(id: i32) -> Option<u8> {
    u8::try_from(id).ok().filter(|id| *id <= 3)
}

impl Display for GameState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GameState::Idle => write!(f, "Idle"),
            GameState::SongSelect => write!(f, "Song select"),
            GameState::Playing => write!(f, "Playing"),
            GameState::Results => write!(f, "Results"),
            GameState::Editing => write!(f, "Editing"),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq)]
pub struct ModInfo {
    pub acronym: String,
    #[serde(default)]
    pub settings: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GameplayMods {
    pub mods: Vec<ModInfo>,
    pub mods_string: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BeatmapData {
    pub client: OsuClient,
    pub state: GameState,
    pub ruleset: Option<u8>,
    pub id: i32,
    pub artist: String,
    pub title: String,
    pub difficulty_name: String,
    pub creator: String,
    pub status: BeatmapStatus,
    pub mods: Option<GameplayMods>,
    pub osu_file_path: Option<String>,
    pub songs_folder: Option<String>,
    // modified time and size of the .osu file, changes when the map is saved
    pub file_stamp: Option<(SystemTime, u64)>,
}

impl BeatmapData {
    pub fn stamp_file(&mut self) {
        self.file_stamp = match (&self.songs_folder, &self.osu_file_path) {
            (Some(songs), Some(rel)) => std::fs::metadata(Path::new(songs).join(rel))
                .ok()
                .and_then(|m| Some((m.modified().ok()?, m.len()))),
            _ => None,
        };
    }
}

#[cfg(windows)]
mod platform {
    use super::MemoryError;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };

    pub struct ProcessHandle {
        pub(super) handle: HANDLE,
    }

    impl ProcessHandle {
        pub fn open(pid: u32) -> Result<Self, MemoryError> {
            unsafe {
                let handle = OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, false, pid)
                    .map_err(|_| MemoryError::AccessDenied)?;

                Ok(Self { handle })
            }
        }

        pub fn read_bytes(&self, addr: usize, size: usize) -> Result<Vec<u8>, MemoryError> {
            let mut buffer = vec![0u8; size];
            let mut bytes_read = 0;

            unsafe {
                ReadProcessMemory(
                    self.handle,
                    addr as *const _,
                    buffer.as_mut_ptr() as *mut _,
                    size,
                    Some(&mut bytes_read),
                )
                .map_err(|e| {
                    MemoryError::ReadFailed(format!("ReadProcessMemory failed: {:?}", e))
                })?;
            }

            if bytes_read != size {
                return Err(MemoryError::ReadFailed(format!(
                    "Expected {} bytes, read {}",
                    size, bytes_read
                )));
            }

            Ok(buffer)
        }
    }

    impl Drop for ProcessHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::MemoryError;
    use std::fs::File;
    use std::os::unix::io::AsRawFd;

    pub struct ProcessHandle {
        mem_file: File,
    }

    impl ProcessHandle {
        pub fn open(pid: u32) -> Result<Self, MemoryError> {
            let path = format!("/proc/{}/mem", pid);
            let mem_file = File::open(&path).map_err(|e| {
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    MemoryError::AccessDenied
                } else {
                    MemoryError::ProcessNotFound
                }
            })?;

            Ok(Self { mem_file })
        }

        pub fn read_bytes(&self, addr: usize, size: usize) -> Result<Vec<u8>, MemoryError> {
            let mut buffer = vec![0u8; size];
            let fd = self.mem_file.as_raw_fd();
            let result = unsafe {
                libc::pread(
                    fd,
                    buffer.as_mut_ptr() as *mut libc::c_void,
                    size,
                    addr as libc::off_t,
                )
            };

            if result < 0 {
                let err = std::io::Error::last_os_error();
                if matches!(err.raw_os_error(), Some(libc::EPERM | libc::EACCES)) {
                    return Err(MemoryError::AccessDenied);
                }
                return Err(MemoryError::ReadFailed(format!("pread failed: {}", err)));
            }

            if (result as usize) != size {
                return Err(MemoryError::ReadFailed(format!(
                    "Expected {} bytes, read {}",
                    size, result
                )));
            }

            Ok(buffer)
        }
    }
}

// pread is atomic (linux)
// and ReadProcessMemory also self-contained (windows)
// so this should be thread-safe
unsafe impl Send for platform::ProcessHandle {}
unsafe impl Sync for platform::ProcessHandle {}

#[allow(dead_code)]
pub struct ProcessMemory {
    pid: u32,
    handle: platform::ProcessHandle,
}

impl ProcessMemory {
    pub fn new(pid: u32) -> Result<Self, MemoryError> {
        let handle = platform::ProcessHandle::open(pid)?;
        Ok(Self { pid, handle })
    }

    fn read_bytes(&self, addr: usize, size: usize) -> Result<Vec<u8>, MemoryError> {
        self.handle.read_bytes(addr, size)
    }

    pub fn read_ptr(&self, addr: usize) -> Result<usize, MemoryError> {
        let bytes = self.read_bytes(addr, std::mem::size_of::<usize>())?;
        Ok(usize::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub fn read_ptr32(&self, addr: usize) -> Result<usize, MemoryError> {
        let bytes = self.read_bytes(addr, 4)?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()) as usize)
    }

    pub fn read_i32(&self, addr: usize) -> Result<i32, MemoryError> {
        let bytes = self.read_bytes(addr, 4)?;
        Ok(i32::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub fn read_u16(&self, addr: usize) -> Result<u16, MemoryError> {
        let bytes = self.read_bytes(addr, 2)?;
        Ok(u16::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub fn read_f64(&self, addr: usize) -> Result<f64, MemoryError> {
        let bytes = self.read_bytes(addr, 8)?;
        Ok(f64::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub fn read_f32(&self, addr: usize) -> Result<f32, MemoryError> {
        let bytes = self.read_bytes(addr, 4)?;
        Ok(f32::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub fn read_u32(&self, addr: usize) -> Result<u32, MemoryError> {
        let bytes = self.read_bytes(addr, 4)?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub fn read_u64(&self, addr: usize) -> Result<u64, MemoryError> {
        let bytes = self.read_bytes(addr, 8)?;
        Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub fn pattern_scan(
        &self,
        pattern: &[u8],
        mask: &[bool],
        max_address: Option<usize>,
    ) -> Result<usize, MemoryError> {
        self.pattern_scan_first_valid(pattern, mask, max_address, 1, |_| true)
    }

    pub fn pattern_scan_first_valid(
        &self,
        pattern: &[u8],
        mask: &[bool],
        max_address: Option<usize>,
        max_candidates: usize,
        mut validate: impl FnMut(usize) -> bool,
    ) -> Result<usize, MemoryError> {
        let max_address = max_address.unwrap_or(usize::MAX);
        let mut regions: usize = 0;
        let mut bytes: usize = 0;
        let mut tried: usize = 0;
        let mut found: Option<usize> = None;

        let mut on_match = |addr: usize| -> bool {
            tried += 1;
            if validate(addr) {
                found = Some(addr);
                true
            } else {
                tried >= max_candidates
            }
        };

        #[cfg(windows)]
        {
            use windows::Win32::System::Memory::{
                MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
                PAGE_READONLY, PAGE_READWRITE, VirtualQueryEx,
            };

            unsafe {
                let mut address: usize = 0;
                let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();

                while VirtualQueryEx(
                    self.handle.handle,
                    Some(address as *const _),
                    &mut mbi,
                    std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                ) != 0
                {
                    if mbi.State == MEM_COMMIT
                        && (mbi.Protect == PAGE_READONLY
                            || mbi.Protect == PAGE_READWRITE
                            || mbi.Protect == PAGE_EXECUTE_READ
                            || mbi.Protect == PAGE_EXECUTE_READWRITE)
                        && (mbi.BaseAddress as usize) < max_address
                    {
                        regions += 1;
                        bytes += mbi.RegionSize;

                        let stop = self.scan_region(
                            mbi.BaseAddress as usize,
                            mbi.RegionSize,
                            pattern,
                            mask,
                            &mut on_match,
                        )?;

                        if stop {
                            break;
                        }
                    }

                    address = (mbi.BaseAddress as usize) + mbi.RegionSize;
                }
            }
        }

        #[cfg(target_os = "linux")]
        {
            let maps_path = format!("/proc/{}/maps", self.pid);
            let maps_content = std::fs::read_to_string(&maps_path)?;

            for line in maps_content.lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() < 2 {
                    continue;
                }

                if !parts[1].starts_with('r') {
                    continue;
                }

                let addr_parts: Vec<&str> = parts[0].split('-').collect();
                if addr_parts.len() != 2 {
                    continue;
                }

                let start = usize::from_str_radix(addr_parts[0], 16).unwrap_or(0);
                let end = usize::from_str_radix(addr_parts[1], 16).unwrap_or(0);

                if start == 0 || end == 0 || end <= start || start >= max_address {
                    continue;
                }

                regions += 1;
                bytes += end - start;

                let stop = self.scan_region(start, end - start, pattern, mask, &mut on_match)?;

                if stop {
                    break;
                }
            }
        }

        log_debug!(
            "memory",
            "Pattern scan tried {} candidate(s) after scanning {} regions ({} MiB)",
            tried,
            regions,
            bytes >> 20
        );

        found.ok_or(MemoryError::PatternNotFound)
    }

    fn scan_region(
        &self,
        start: usize,
        size: usize,
        pattern: &[u8],
        mask: &[bool],
        on_match: &mut impl FnMut(usize) -> bool,
    ) -> Result<bool, MemoryError> {
        const SCAN_CHUNK_SIZE: usize = 1 << 20;
        let overlap = pattern.len().saturating_sub(1);
        let mut offset = 0;

        while offset < size {
            let chunk_size = SCAN_CHUNK_SIZE.min(size - offset);
            match self.read_bytes(start + offset, chunk_size) {
                Ok(data) => {
                    let mut search_from = 0;
                    while let Some(found) = find_pattern(&data[search_from..], pattern, mask) {
                        let addr = start + offset + search_from + found;
                        if on_match(addr) {
                            return Ok(true);
                        }
                        search_from += found + 1;
                        if search_from >= data.len() {
                            break;
                        }
                    }
                }
                Err(MemoryError::AccessDenied) => return Err(MemoryError::AccessDenied),
                Err(_) => {}
            }
            offset += chunk_size.saturating_sub(overlap).max(1);
        }

        Ok(false)
    }
}

fn find_pattern(data: &[u8], pattern: &[u8], mask: &[bool]) -> Option<usize> {
    if pattern.len() != mask.len() || data.len() < pattern.len() {
        return None;
    }

    for i in 0..=(data.len() - pattern.len()) {
        let mut found = true;
        for j in 0..pattern.len() {
            if mask[j] && data[i + j] != pattern[j] {
                found = false;
                break;
            }
        }
        if found {
            return Some(i);
        }
    }

    None
}

pub fn detect_lazer_version(exe_path: &Path) -> Option<String> {
    let version_file = exe_path.parent()?.join("sq.version");
    let content = std::fs::read_to_string(&version_file).ok()?;

    let version_start = content.find("<version>")? + "<version>".len();
    let version_end = content[version_start..].find("</version>")?;
    let version_str = &content[version_start..version_start + version_end];

    // drop the release stream suffix (-lazer, -tachyon)
    let version = version_str
        .split_once('-')
        .map_or(version_str, |(version, _)| version)
        .to_string();

    Some(version)
}

#[derive(Debug, Clone)]
pub struct DetectedProcess {
    pub client: OsuClient,
    pub pid: u32,
    pub version: Option<String>,
    pub songs_folder: Option<String>,
    pub run_time_secs: u64,
}

pub fn is_process_alive(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[Pid::from_u32(pid)]),
        true,
        ProcessRefreshKind::nothing(),
    );
    system.process(Pid::from_u32(pid)).is_some()
}

pub fn detect_osu_processes() -> Vec<DetectedProcess> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::everything(),
    );

    let mut result = Vec::new();
    let mut found = [false; 2];

    for (pid, process) in system.processes() {
        let name = process.name().to_string_lossy().to_ascii_lowercase();

        let is_osu = name.contains("osu!") || name == "osu!.exe" || name == "osu!";
        if !is_osu {
            continue;
        }

        let exe_path = process.exe();
        let is_lazer = is_lazer_process(exe_path);

        let client = if is_lazer {
            OsuClient::Lazer
        } else {
            OsuClient::Stable
        };

        let version = if is_lazer {
            exe_path.and_then(detect_lazer_version)
        } else {
            None
        };

        log_debug!(
            "process",
            "Detected osu! process: name={:?}, exe={:?}, classified as {:?}",
            name,
            exe_path,
            client
        );

        let songs_folder = if !is_lazer {
            find_songs_folder(exe_path, process)
        } else {
            None
        };

        let index = if is_lazer { 1 } else { 0 };
        if !found[index] {
            result.push(DetectedProcess {
                client,
                pid: pid.as_u32(),
                version,
                songs_folder,
                run_time_secs: process.run_time(),
            });
            found[index] = true;
        }
    }

    result
}

#[allow(clippy::needless_return)]
fn is_lazer_process(exe_path: Option<&Path>) -> bool {
    let exe_str = exe_path.and_then(|p| p.to_str()).unwrap_or("");
    let lower = exe_str.to_lowercase();

    #[cfg(target_os = "linux")]
    {
        if lower.contains("wine") || lower.contains("proton") {
            return false;
        }
        return true;
    }

    #[cfg(not(target_os = "linux"))]
    {
        lower.contains("lazer")
    }
}

#[allow(clippy::needless_return)]
fn find_songs_folder(exe_path: Option<&Path>, process: &sysinfo::Process) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let _ = exe_path;
        return find_songs_folder_linux(process);
    }

    #[cfg(not(target_os = "linux"))]
    {
        let _ = process;
        let folder = exe_path.and_then(|p| p.parent()).map(|p| p.join("Songs"));

        if let Some(ref path) = folder
            && !path.exists()
        {
            log_debug!(
                "process",
                "Songs folder does not exist at expected path: {:?}",
                path
            );
        }

        folder
            .filter(|p| p.exists())
            .and_then(|p| p.to_str().map(|s| s.to_string()))
    }
}

#[cfg(target_os = "linux")]
fn find_songs_folder_linux(process: &sysinfo::Process) -> Option<String> {
    for arg in process.cmd() {
        let arg_str = arg.to_string_lossy();
        if !arg_str.to_lowercase().contains("osu!") {
            continue;
        }
        let path = Path::new(arg_str.as_ref());
        if let Some(parent) = path.parent() {
            let songs = parent.join("Songs");
            if songs.exists() {
                log_debug!("process", "Found Songs folder from cmdline: {:?}", songs);
                return songs.to_str().map(|s| s.to_string());
            }
        }
    }

    if let Some(cwd) = process.cwd() {
        let songs = cwd.join("Songs");
        if songs.exists() {
            log_debug!("process", "Found Songs folder from cwd: {:?}", songs);
            return songs.to_str().map(|s| s.to_string());
        }
    }

    log_debug!(
        "process",
        "Could not find Songs folder for Wine osu! Stable"
    );
    None
}

pub fn privilege_hint() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "Try running as root, or set ptrace_scope: echo 0 | sudo tee /proc/sys/kernel/yama/ptrace_scope"
    }
    #[cfg(not(target_os = "linux"))]
    {
        "Try running with admin/root privileges."
    }
}

pub fn order_mods(mods: &mut [ModInfo]) -> String {
    #[rustfmt::skip]
    const MOD_ORDER: &[&str] = &[
        // difficulty reduction
        "EZ", "NF", "HT", "DC",
        // difficulty increase
        "HD", "DT", "NC", "HR", "FL",
        // precision
        "SD", "PF", "AC", "BL",
        // conversion
        "TD", "SO", "FR", "TP",
        // automation
        "AT", "CN", "RX", "AP",
        // system
        "CL", "DA", "RD", "MR",
        // fun
        "TR", "WG", "SI", "GR", "DF", "WU", "WD", "TC", "BR", "AD",
        "MU", "NS", "MG", "RP", "AS", "DP", "BM", "CO",
        // other
        "AL", "SG", "NM",
        // mania
        "1K", "2K", "3K", "4K", "5K", "6K", "7K", "8K", "9K", "FI",
    ];

    mods.sort_by_key(|m| {
        MOD_ORDER
            .iter()
            .position(|&known| known == m.acronym)
            .unwrap_or(usize::MAX)
    });

    if mods.is_empty() {
        return "NoMod".to_string();
    }

    mods.iter().map(mod_display).collect::<Vec<_>>().join("")
}

pub fn rate_mod_default(acronym: &str) -> Option<f64> {
    match acronym {
        "DT" | "NC" => Some(1.5),
        "HT" | "DC" => Some(0.75),
        _ => None,
    }
}

fn mod_display(m: &ModInfo) -> String {
    let Some(default_rate) = rate_mod_default(&m.acronym) else {
        return m.acronym.clone();
    };

    let custom_rate = m
        .settings
        .as_ref()
        .and_then(|s| s.get("speed_change"))
        .and_then(|v| v.as_f64());

    match custom_rate {
        Some(rate) if (rate - default_rate).abs() > 0.001 => {
            format!("{}({}x)", m.acronym, rate)
        }
        _ => m.acronym.clone(),
    }
}

pub fn parse_pattern(pattern_str: &str) -> (Vec<u8>, Vec<bool>) {
    let parts: Vec<&str> = pattern_str.split_whitespace().collect();
    let mut pattern = Vec::with_capacity(parts.len());
    let mut mask = Vec::with_capacity(parts.len());

    for part in parts {
        if part == "??" {
            pattern.push(0x00);
            mask.push(false);
        } else {
            pattern.push(u8::from_str_radix(part, 16).unwrap_or(0));
            mask.push(true);
        }
    }

    (pattern, mask)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn publishing_updates_the_snapshot_and_reports_a_change_once() {
        let (tx, mut rx) = mpsc::channel(10);
        let profile = Some(UserProfile {
            username: "Player".to_string(),
            rank: 1,
            pp: 0.0,
            accuracy: 0.0,
            play_count: 0,
            level: 1,
        });

        publish_profile(profile.clone(), &tx).await;
        publish_profile(profile.clone(), &tx).await;

        assert_eq!(current_snapshot().profile, profile);
        assert!(matches!(
            rx.try_recv(),
            Ok(MemoryEvent::ProfileChanged(Some(_)))
        ));
        assert!(rx.try_recv().is_err());

        publish_profile(None, &tx).await;
        assert_eq!(current_snapshot().profile, None);
    }

    fn mod_info(acronym: &str, settings: Option<serde_json::Value>) -> ModInfo {
        ModInfo {
            acronym: acronym.to_string(),
            settings,
        }
    }

    #[test]
    fn order_mods_sorts_and_concatenates() {
        let mut mods = vec![mod_info("DT", None), mod_info("HD", None)];
        assert_eq!(order_mods(&mut mods), "HDDT");
    }

    #[test]
    fn order_mods_empty_is_nomod() {
        assert_eq!(order_mods(&mut []), "NoMod");
    }

    #[test]
    fn custom_rate_is_shown() {
        let mut mods = vec![mod_info(
            "DT",
            Some(serde_json::json!({ "speed_change": 1.25 })),
        )];
        assert_eq!(order_mods(&mut mods), "DT(1.25x)");
    }

    #[test]
    fn default_rate_is_not_shown() {
        let mut mods = vec![mod_info(
            "DT",
            Some(serde_json::json!({ "speed_change": 1.5 })),
        )];
        assert_eq!(order_mods(&mut mods), "DT");
    }

    #[test]
    fn non_rate_settings_are_not_shown() {
        let mut mods = vec![mod_info(
            "DA",
            Some(serde_json::json!({ "approach_rate": 10.0 })),
        )];
        assert_eq!(order_mods(&mut mods), "DA");
    }

    #[test]
    fn stable_status_maps_to_a_state() {
        assert_eq!(GameState::from_stable_status(0), GameState::Idle);
        assert_eq!(GameState::from_stable_status(1), GameState::Editing);
        assert_eq!(GameState::from_stable_status(2), GameState::Playing);
        assert_eq!(GameState::from_stable_status(4), GameState::SongSelect);
        assert_eq!(GameState::from_stable_status(5), GameState::SongSelect);
        assert_eq!(GameState::from_stable_status(7), GameState::Results);
        assert_eq!(GameState::from_stable_status(11), GameState::Idle);
    }

    #[test]
    fn decimals_are_scaled_and_signed() {
        assert_eq!(decimal_to_f64(0, 0, 8123), 8123.0);
        assert_eq!(decimal_to_f64(2 << 16, 0, 812_345), 8123.45);
        assert_eq!(decimal_to_f64(0x8000_0000 | (1 << 16), 0, 15), -1.5);
        assert_eq!(decimal_to_f64(0, 1, 0), 2f64.powi(64));
    }

    #[test]
    fn only_official_rulesets_are_known() {
        assert_eq!(known_ruleset(0), Some(0));
        assert_eq!(known_ruleset(3), Some(3));
        assert_eq!(known_ruleset(4), None);
        assert_eq!(known_ruleset(-1), None);
    }

    #[test]
    fn a_state_change_changes_the_beatmap() {
        let dir = std::env::temp_dir();
        let selecting = beatmap_at(&dir, "missing.osu");
        let playing = BeatmapData {
            state: GameState::Playing,
            ..selecting.clone()
        };

        assert_ne!(selecting, playing);
        assert_eq!(playing.state.to_string(), "Playing");
    }

    fn beatmap_at(songs_folder: &Path, file: &str) -> BeatmapData {
        let mut beatmap = BeatmapData {
            client: OsuClient::Stable,
            state: GameState::Idle,
            ruleset: None,
            id: 0,
            artist: "artist".to_string(),
            title: "title".to_string(),
            difficulty_name: "diff".to_string(),
            creator: "creator".to_string(),
            status: BeatmapStatus::NotSubmitted,
            mods: None,
            osu_file_path: Some(file.to_string()),
            songs_folder: songs_folder.to_str().map(str::to_string),
            file_stamp: None,
        };
        beatmap.stamp_file();
        beatmap
    }

    #[test]
    fn saving_the_map_file_changes_the_beatmap() {
        let dir = std::env::temp_dir().join(format!("osu-twitchbot-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("map.osu"), "one object").unwrap();

        let before = beatmap_at(&dir, "map.osu");
        assert_eq!(before, beatmap_at(&dir, "map.osu"));

        std::fs::write(dir.join("map.osu"), "one object, then another").unwrap();
        let after = beatmap_at(&dir, "map.osu");
        std::fs::remove_dir_all(&dir).unwrap();

        assert_ne!(before, after);
    }

    #[test]
    fn unsubmitted_difficulties_with_the_same_id_differ() {
        let dir = Path::new("missing");
        let mut other = beatmap_at(dir, "a.osu");
        other.difficulty_name = "other diff".to_string();
        other.osu_file_path = Some("b.osu".to_string());

        assert_ne!(beatmap_at(dir, "a.osu"), other);
    }
}
