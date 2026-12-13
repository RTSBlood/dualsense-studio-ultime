//! Accès Windows : sonde sans droits (SetupAPI, IOCTL du concentrateur USB, registre,
//! gestionnaire de services) et opérations exécutées par l'aide élevée.

use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::{Duration, Instant};

use windows::core::{w, GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_Status, CM_Get_Device_IDW, CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW,
    CM_Get_Parent, CM_Locate_DevNodeW, SetupDiCallClassInstaller, SetupDiCreateDeviceInfoList,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceInstallParamsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDevRegKey, SetupDiOpenDeviceInfoW,
    SetupDiSetClassInstallParamsW, SetupDiSetDeviceRegistryPropertyW, CM_DEVNODE_STATUS_FLAGS,
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_LOCATE_DEVNODE_NORMAL, CM_PROB, CR_SUCCESS, DICS_FLAG_CONFIGSPECIFIC,
    DICS_FLAG_GLOBAL, DICS_PROPCHANGE, DIF_PROPERTYCHANGE, DIGCF_ALLCLASSES, DIGCF_PRESENT, DIREG_DRV, DI_NEEDREBOOT,
    DI_NEEDRESTART, DN_HAS_PROBLEM, DN_STARTED, HDEVINFO, SETUP_DI_GET_CLASS_DEVS_FLAGS, SETUP_DI_REGISTRY_PROPERTY,
    SPDRP_ADDRESS, SPDRP_LOWERFILTERS, SP_CLASSINSTALL_HEADER, SP_DEVINFO_DATA, SP_DEVINSTALL_PARAMS_W,
    SP_PROPCHANGE_PARAMS,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_SERVICE_ALREADY_RUNNING,
    ERROR_SERVICE_DOES_NOT_EXIST, GENERIC_WRITE, HANDLE, HWND, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_VALUE_TYPE,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, StartServiceW, SC_HANDLE, SC_MANAGER_CONNECT,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};

use super::{
    b_interval_for, build_multi_sz, controller_node_kind, find_hid_interrupt_in, has_filter, parse_multi_sz,
    with_filter, without_filter, DriverInfo, HelperCode, HelperOutcome, HelperRequest, NodeReport, ProbeReport,
    ServiceState, UsbSpeed,
};
use crate::hid::protocol::{ControllerKind, PRODUCT_ID_DUALSENSE, PRODUCT_ID_DUALSENSE_EDGE, VENDOR_ID_SONY};

/// GUID_DEVINTERFACE_USB_HUB.
const GUID_DEVINTERFACE_USB_HUB: GUID = GUID::from_u128(0xf18a0e88_c30c_11d0_8815_00a0c906bed8);
/// usbioctl.h : CTL_CODE(FILE_DEVICE_USB, …, METHOD_BUFFERED, FILE_ANY_ACCESS).
const IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX: u32 = 0x0022_0448;
const IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION: u32 = 0x0022_0410;
/// USB_NODE_CONNECTION_INFORMATION_EX (aligné sur 1 octet) : en-tête de 35 octets puis
/// USB_PIPE_INFO de 11 octets (descripteur de point de terminaison + ScheduleOffset).
const CONNECTION_INFO_HEADER: usize = 35;
const PIPE_INFO_LEN: usize = 11;
const MAX_PIPES: usize = 32;
/// USB_DESCRIPTOR_REQUEST : ConnectionIndex (4) + paquet SETUP (8), puis les données.
const DESCRIPTOR_REQUEST_HEADER: usize = 12;
const DESCRIPTOR_DATA_LEN: usize = 4096;
/// Valeur lue par hidusbf dans la clé logicielle du nœud.
const OVERRIDE_VALUE: PCWSTR = w!("bInterval");
const SERVICE_NAME: PCWSTR = w!("hidusbf");
const RESTART_TIMEOUT: Duration = Duration::from_secs(6);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_path(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Code Win32 d'une erreur de la crate `windows` (HRESULT 0x8007xxxx → xxxx).
fn win32_code(e: &windows::core::Error) -> u32 {
    let h = e.code().0 as u32;
    if h & 0xFFFF_0000 == 0x8007_0000 {
        h & 0xFFFF
    } else {
        h
    }
}

// --- Poignées libérées automatiquement ---------------------------------------

struct DevInfoList(HDEVINFO);

impl Drop for DevInfoList {
    fn drop(&mut self) {
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct ScHandle(SC_HANDLE);

impl Drop for ScHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

/// COM pour le thread courant (ShellExecuteExW le demande).
pub struct ComGuard(bool);

impl ComGuard {
    pub fn init() -> Self {
        let flags = COINIT(COINIT_APARTMENTTHREADED.0 | COINIT_DISABLE_OLE1DDE.0);
        Self(unsafe { CoInitializeEx(None, flags) }.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

// ---------------------------------------------------------------------------
// Sonde (aucun droit requis).
// ---------------------------------------------------------------------------

pub fn probe() -> ProbeReport {
    ProbeReport {
        node: find_controller_node(None),
        service: service_state(),
        driver: driver_info(),
        memory_integrity: memory_integrity(),
        elevated: is_elevated(),
    }
}

/// Premier nœud USB parent de DualSense / Edge présent, ou celui dont l'identifiant est `wanted`.
fn find_controller_node(wanted: Option<&str>) -> Option<NodeReport> {
    unsafe {
        let flags = SETUP_DI_GET_CLASS_DEVS_FLAGS(DIGCF_PRESENT.0 | DIGCF_ALLCLASSES.0);
        let list = DevInfoList(SetupDiGetClassDevsW(None, w!("USB"), HWND::default(), flags).ok()?);
        let mut index = 0u32;
        loop {
            let mut data = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInfo(list.0, index, &mut data).is_err() {
                return None;
            }
            index += 1;
            let Some(id) = instance_id(list.0, &data) else { continue };
            let Some(kind) = controller_node_kind(&id) else { continue };
            if wanted.is_none_or(|w| w.eq_ignore_ascii_case(&id)) {
                return Some(describe_node(list.0, &data, id, kind));
            }
        }
    }
}

unsafe fn instance_id(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> Option<String> {
    let mut buf = [0u16; 512];
    SetupDiGetDeviceInstanceIdW(set, data, Some(&mut buf), None).ok()?;
    Some(from_wide(&buf))
}

/// Propriété de registre d'un nœud (None si elle n'existe pas).
unsafe fn device_property(set: HDEVINFO, data: &SP_DEVINFO_DATA, prop: SETUP_DI_REGISTRY_PROPERTY) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 512];
    let mut required = 0u32;
    match SetupDiGetDeviceRegistryPropertyW(set, data, prop, None, Some(&mut buf), Some(&mut required)) {
        Ok(()) => {}
        Err(e) if win32_code(&e) == ERROR_INSUFFICIENT_BUFFER.0 && required as usize > buf.len() => {
            buf = vec![0u8; required as usize];
            SetupDiGetDeviceRegistryPropertyW(set, data, prop, None, Some(&mut buf), Some(&mut required)).ok()?;
        }
        Err(_) => return None,
    }
    buf.truncate(required as usize);
    Some(buf)
}

unsafe fn lower_filters(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> Vec<String> {
    device_property(set, data, SPDRP_LOWERFILTERS).map(|b| parse_multi_sz(&b)).unwrap_or_default()
}

unsafe fn describe_node(set: HDEVINFO, data: &SP_DEVINFO_DATA, id: String, kind: ControllerKind) -> NodeReport {
    let port = device_property(set, data, SPDRP_ADDRESS)
        .filter(|b| b.len() >= 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let usb = match port {
        Some(p) => read_usb(data.DevInst, p, kind),
        None => Err("numéro de port USB inconnu".to_owned()),
    };
    let (usb, usb_error) = match usb {
        Ok(u) => (Some(u), None),
        Err(e) => (None, Some(e)),
    };
    NodeReport {
        instance_id: id,
        kind,
        speed: usb.as_ref().map(|u| u.speed),
        original_b_interval: usb.as_ref().and_then(|u| u.original),
        effective_b_interval: usb.as_ref().and_then(|u| u.effective),
        override_b_interval: read_override(set, data),
        lower_filters: lower_filters(set, data),
        problem: node_problem(data.DevInst),
        usb_error,
    }
}

/// Code de problème du Gestionnaire de périphériques, s'il y en a un.
unsafe fn node_problem(devinst: u32) -> Option<u32> {
    let mut status = CM_DEVNODE_STATUS_FLAGS(0);
    let mut problem = CM_PROB(0);
    if CM_Get_DevNode_Status(&mut status, &mut problem, devinst, 0) != CR_SUCCESS {
        return None;
    }
    status.contains(DN_HAS_PROBLEM).then_some(problem.0)
}

/// Valeur `bInterval` de hidusbf (DWORD non nul) dans la clé logicielle du nœud.
unsafe fn read_override(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> Option<u8> {
    let key = RegKey(SetupDiOpenDevRegKey(set, data, DICS_FLAG_GLOBAL.0, 0, DIREG_DRV, KEY_QUERY_VALUE.0).ok()?);
    let mut ty = REG_VALUE_TYPE(0);
    let mut value = [0u8; 4];
    let mut len = value.len() as u32;
    let err = RegQueryValueExW(key.0, OVERRIDE_VALUE, None, Some(&mut ty), Some(value.as_mut_ptr()), Some(&mut len));
    if err.0 != 0 || ty != REG_DWORD || len != 4 {
        return None;
    }
    u8::try_from(u32::from_le_bytes(value)).ok().filter(|&b| b != 0)
}

struct UsbRead {
    speed: UsbSpeed,
    original: Option<u8>,
    effective: Option<u8>,
}

/// Vitesse et `bInterval` du port, lus auprès du concentrateur USB parent.
unsafe fn read_usb(devinst: u32, port: u32, kind: ControllerKind) -> Result<UsbRead, String> {
    let mut parent = 0u32;
    if CM_Get_Parent(&mut parent, devinst, 0) != CR_SUCCESS {
        return Err("concentrateur USB parent introuvable".to_owned());
    }
    let mut hub_id = [0u16; 512];
    if CM_Get_Device_IDW(parent, &mut hub_id, 0) != CR_SUCCESS {
        return Err("identifiant du concentrateur USB illisible".to_owned());
    }
    let hub = open_hub(&hub_interface(&hub_id)?)?;
    let info = connection_info(&hub, port)?;
    let expected_pid = match kind {
        ControllerKind::DualSense => PRODUCT_ID_DUALSENSE,
        ControllerKind::DualSenseEdge => PRODUCT_ID_DUALSENSE_EDGE,
    };
    if info.vid != VENDOR_ID_SONY || info.pid != expected_pid {
        return Err(format!("le port {port} ne correspond pas à la manette"));
    }
    let speed = UsbSpeed::from_raw(info.speed).ok_or_else(|| format!("vitesse USB inconnue ({})", info.speed))?;
    let endpoint = config_descriptor(&hub, port).ok().as_deref().and_then(find_hid_interrupt_in);
    let effective = endpoint.and_then(|ep| info.pipes.iter().find(|p| p.0 == ep.address).map(|p| p.1));
    Ok(UsbRead { speed, original: endpoint.map(|e| e.b_interval), effective })
}

unsafe fn hub_interface(hub_id: &[u16]) -> Result<Vec<u16>, String> {
    let id = PCWSTR(hub_id.as_ptr());
    let mut len = 0u32;
    if CM_Get_Device_Interface_List_SizeW(&mut len, &GUID_DEVINTERFACE_USB_HUB, id, CM_GET_DEVICE_INTERFACE_LIST_PRESENT)
        != CR_SUCCESS
        || len <= 1
    {
        return Err("interface du concentrateur USB introuvable".to_owned());
    }
    let mut buf = vec![0u16; len as usize];
    if CM_Get_Device_Interface_ListW(&GUID_DEVINTERFACE_USB_HUB, id, &mut buf, CM_GET_DEVICE_INTERFACE_LIST_PRESENT)
        != CR_SUCCESS
    {
        return Err("interface du concentrateur USB illisible".to_owned());
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if end == 0 {
        return Err("interface du concentrateur USB introuvable".to_owned());
    }
    buf.truncate(end);
    buf.push(0);
    Ok(buf)
}

unsafe fn open_hub(path: &[u16]) -> Result<OwnedHandle, String> {
    let p = PCWSTR(path.as_ptr());
    let share = FILE_SHARE_MODE(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0);
    let attrs = FILE_FLAGS_AND_ATTRIBUTES(0);
    // Accès 0 : suffisant pour les IOCTL FILE_ANY_ACCESS et autorisé aux comptes standard.
    CreateFileW(p, 0, share, None, OPEN_EXISTING, attrs, HANDLE::default())
        .or_else(|_| CreateFileW(p, GENERIC_WRITE.0, share, None, OPEN_EXISTING, attrs, HANDLE::default()))
        .map(OwnedHandle)
        .map_err(|e| format!("ouverture du concentrateur USB impossible (erreur {})", win32_code(&e)))
}

struct ConnectionInfo {
    vid: u16,
    pid: u16,
    speed: u8,
    /// (adresse, bInterval) des canaux ouverts.
    pipes: Vec<(u8, u8)>,
}

unsafe fn connection_info(hub: &OwnedHandle, port: u32) -> Result<ConnectionInfo, String> {
    let mut buf = vec![0u8; CONNECTION_INFO_HEADER + PIPE_INFO_LEN * MAX_PIPES];
    buf[..4].copy_from_slice(&port.to_le_bytes());
    let len = buf.len() as u32;
    let mut returned = 0u32;
    DeviceIoControl(
        hub.0,
        IOCTL_USB_GET_NODE_CONNECTION_INFORMATION_EX,
        Some(buf.as_ptr() as *const c_void),
        len,
        Some(buf.as_mut_ptr() as *mut c_void),
        len,
        Some(&mut returned),
        None,
    )
    .map_err(|e| format!("lecture du port USB impossible (erreur {})", win32_code(&e)))?;
    let returned = returned as usize;
    if returned < CONNECTION_INFO_HEADER {
        return Err("réponse du concentrateur USB trop courte".to_owned());
    }
    // Descripteur de périphérique en +4 : idVendor en +8, idProduct en +10 ; Speed en +23.
    let count = u32::from_le_bytes([buf[27], buf[28], buf[29], buf[30]]) as usize;
    let pipes = (0..count.min(MAX_PIPES))
        .map(|k| CONNECTION_INFO_HEADER + k * PIPE_INFO_LEN)
        .take_while(|&o| o + 7 <= returned)
        .map(|o| (buf[o + 2], buf[o + 6]))
        .collect();
    Ok(ConnectionInfo {
        vid: u16::from_le_bytes([buf[12], buf[13]]),
        pid: u16::from_le_bytes([buf[14], buf[15]]),
        speed: buf[23],
        pipes,
    })
}

/// Descripteur de configuration complet, demandé à la manette via son concentrateur.
unsafe fn config_descriptor(hub: &OwnedHandle, port: u32) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; DESCRIPTOR_REQUEST_HEADER + DESCRIPTOR_DATA_LEN];
    buf[..4].copy_from_slice(&port.to_le_bytes());
    // wValue : (USB_CONFIGURATION_DESCRIPTOR_TYPE << 8) | index 0 ; wLength : taille des données.
    buf[6..8].copy_from_slice(&(2u16 << 8).to_le_bytes());
    buf[10..12].copy_from_slice(&(DESCRIPTOR_DATA_LEN as u16).to_le_bytes());
    let len = buf.len() as u32;
    let mut returned = 0u32;
    DeviceIoControl(
        hub.0,
        IOCTL_USB_GET_DESCRIPTOR_FROM_NODE_CONNECTION,
        Some(buf.as_ptr() as *const c_void),
        len,
        Some(buf.as_mut_ptr() as *mut c_void),
        len,
        Some(&mut returned),
        None,
    )
    .map_err(|e| format!("lecture du descripteur USB impossible (erreur {})", win32_code(&e)))?;
    let end = (returned as usize).clamp(DESCRIPTOR_REQUEST_HEADER, buf.len());
    let data = &buf[DESCRIPTOR_REQUEST_HEADER..end];
    if data.len() < 9 || data[1] != 2 {
        return Err("descripteur de configuration invalide".to_owned());
    }
    let total = usize::from(u16::from_le_bytes([data[2], data[3]]));
    Ok(data[..total.min(data.len())].to_vec())
}

fn service_state() -> ServiceState {
    unsafe {
        let scm = match OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) {
            Ok(h) => ScHandle(h),
            Err(e) => return ServiceState::Unknown(win32_code(&e)),
        };
        let svc = match OpenServiceW(scm.0, SERVICE_NAME, SERVICE_QUERY_STATUS) {
            Ok(h) => ScHandle(h),
            Err(e) if win32_code(&e) == ERROR_SERVICE_DOES_NOT_EXIST.0 => return ServiceState::Missing,
            Err(e) => return ServiceState::Unknown(win32_code(&e)),
        };
        let mut status = SERVICE_STATUS::default();
        match QueryServiceStatus(svc.0, &mut status) {
            Ok(()) if status.dwCurrentState == SERVICE_RUNNING => ServiceState::Running,
            Ok(()) => ServiceState::Stopped,
            Err(e) => ServiceState::Unknown(win32_code(&e)),
        }
    }
}

/// Version et description de %SystemRoot%\System32\drivers\hidusbf.sys.
fn driver_info() -> Option<DriverInfo> {
    let root = std::env::var_os("SystemRoot")?;
    let path = Path::new(&root).join("System32").join("drivers").join("hidusbf.sys");
    if !path.is_file() {
        return None;
    }
    let wpath = wide_path(&path);
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(wpath.as_ptr()), None);
        if size == 0 {
            return Some(DriverInfo { version: "?".to_owned(), description: String::new() });
        }
        let mut block = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(wpath.as_ptr()), 0, size, block.as_mut_ptr() as *mut c_void).ok()?;
        let (lang, cp) = version_translation(&block).unwrap_or((0x0000, 0x04B0));
        let get = |name: &str| version_string(&block, &format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\{name}"));
        Some(DriverInfo {
            version: get("FileVersion").unwrap_or_else(|| "?".to_owned()),
            description: get("FileDescription").unwrap_or_default(),
        })
    }
}

unsafe fn version_translation(block: &[u8]) -> Option<(u16, u16)> {
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    let key = wide("\\VarFileInfo\\Translation");
    if !VerQueryValueW(block.as_ptr() as *const c_void, PCWSTR(key.as_ptr()), &mut ptr, &mut len).as_bool()
        || ptr.is_null()
        || len < 4
    {
        return None;
    }
    let pair = std::slice::from_raw_parts(ptr as *const u16, 2);
    Some((pair[0], pair[1]))
}

unsafe fn version_string(block: &[u8], sub_block: &str) -> Option<String> {
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    let key = wide(sub_block);
    if !VerQueryValueW(block.as_ptr() as *const c_void, PCWSTR(key.as_ptr()), &mut ptr, &mut len).as_bool()
        || ptr.is_null()
        || len == 0
    {
        return None;
    }
    let s = from_wide(std::slice::from_raw_parts(ptr as *const u16, len as usize));
    Some(s.trim().to_owned())
}

/// Intégrité de la mémoire (HVCI) d'après le réglage de Windows.
fn memory_integrity() -> Option<bool> {
    unsafe {
        let mut key = HKEY::default();
        let path = w!("SYSTEM\\CurrentControlSet\\Control\\DeviceGuard\\Scenarios\\HypervisorEnforcedCodeIntegrity");
        let err = RegOpenKeyExW(HKEY_LOCAL_MACHINE, path, 0, KEY_QUERY_VALUE, &mut key);
        if err == ERROR_FILE_NOT_FOUND {
            return Some(false);
        }
        if err.0 != 0 {
            return None;
        }
        let key = RegKey(key);
        let mut ty = REG_VALUE_TYPE(0);
        let mut value = [0u8; 4];
        let mut len = value.len() as u32;
        let err = RegQueryValueExW(key.0, w!("Enabled"), None, Some(&mut ty), Some(value.as_mut_ptr()), Some(&mut len));
        if err == ERROR_FILE_NOT_FOUND {
            return Some(false);
        }
        (err.0 == 0 && ty == REG_DWORD && len == 4).then(|| u32::from_le_bytes(value) != 0)
    }
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let token = OwnedHandle(token);
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
        .is_ok()
            && elevation.TokenIsElevated != 0
    }
}

// ---------------------------------------------------------------------------
// Lancement de l'aide (processus de l'interface).
// ---------------------------------------------------------------------------

pub enum LaunchError {
    Cancelled,
    Failed(u32),
    Timeout,
}

impl LaunchError {
    pub fn message_fr(&self) -> String {
        match self {
            Self::Cancelled => "Opération annulée : les droits administrateur sont nécessaires pour modifier le \
                                pilote de la manette (fenêtre UAC refusée)."
                .to_owned(),
            Self::Failed(code) => format!("Impossible de lancer l'aide administrateur (erreur Windows {code})."),
            Self::Timeout => "L'aide administrateur ne répond plus (délai de 2 minutes dépassé).".to_owned(),
        }
    }
}

/// Relance l'exécutable avec `args` (élevé via UAC si `elevate`) et attend son code de sortie.
pub fn run_helper_process(args: &[String], elevate: bool, timeout: Duration) -> Result<u32, LaunchError> {
    let exe = std::env::current_exe().map_err(|e| LaunchError::Failed(e.raw_os_error().unwrap_or(0) as u32))?;
    if !elevate {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut child = std::process::Command::new(&exe)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| LaunchError::Failed(e.raw_os_error().unwrap_or(0) as u32))?;
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status.code().unwrap_or(1) as u32),
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
                Ok(None) => {
                    let _ = child.kill();
                    return Err(LaunchError::Timeout);
                }
                Err(e) => return Err(LaunchError::Failed(e.raw_os_error().unwrap_or(0) as u32)),
            }
        }
    }
    let file = wide_path(&exe);
    let params = wide(&super::join_command_line(args));
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            nShow: 0, // SW_HIDE
            ..Default::default()
        };
        if let Err(e) = ShellExecuteExW(&mut info) {
            let code = win32_code(&e);
            return Err(if code == ERROR_CANCELLED.0 { LaunchError::Cancelled } else { LaunchError::Failed(code) });
        }
        if info.hProcess.0.is_null() {
            return Err(LaunchError::Failed(0));
        }
        let process = OwnedHandle(info.hProcess);
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        let wait = WaitForSingleObject(process.0, ms);
        if wait == WAIT_TIMEOUT {
            return Err(LaunchError::Timeout);
        }
        if wait != WAIT_OBJECT_0 {
            return Err(LaunchError::Failed(0));
        }
        let mut code = 1u32;
        GetExitCodeProcess(process.0, &mut code).map_err(|e| LaunchError::Failed(win32_code(&e)))?;
        Ok(code)
    }
}

// ---------------------------------------------------------------------------
// Opérations de l'aide élevée.
// ---------------------------------------------------------------------------

pub fn execute(req: &HelperRequest) -> HelperOutcome {
    match req {
        HelperRequest::Apply { instance_id, target_hz } => apply(req, instance_id, *target_hz),
        HelperRequest::Revert { instance_id } => revert(req, instance_id),
    }
}

/// Nœud ouvert dans une liste SetupAPI à usage unique.
struct OpenNode {
    list: DevInfoList,
    data: SP_DEVINFO_DATA,
}

impl OpenNode {
    fn open(instance_id: &str) -> Result<Self, u32> {
        unsafe {
            let list = DevInfoList(SetupDiCreateDeviceInfoList(None, HWND::default()).map_err(|e| win32_code(&e))?);
            let id = wide(instance_id);
            let mut data = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            SetupDiOpenDeviceInfoW(list.0, PCWSTR(id.as_ptr()), HWND::default(), 0, Some(&mut data))
                .map_err(|e| win32_code(&e))?;
            Ok(Self { list, data })
        }
    }

    fn filters(&self) -> Vec<String> {
        unsafe { lower_filters(self.list.0, &self.data) }
    }

    fn set_filters(&mut self, filters: &[String]) -> Result<(), u32> {
        let bytes = build_multi_sz(filters);
        // Liste vide : la propriété est supprimée (tampon NULL, taille 0).
        let buf = (!filters.is_empty()).then_some(bytes.as_slice());
        unsafe {
            SetupDiSetDeviceRegistryPropertyW(self.list.0, &mut self.data, SPDRP_LOWERFILTERS, buf)
                .map_err(|e| win32_code(&e))
        }
    }

    /// Écrit (Some) ou supprime (None) la valeur `bInterval` de hidusbf.
    fn set_override(&self, value: Option<u8>) -> Result<(), u32> {
        unsafe {
            let access = KEY_QUERY_VALUE.0 | KEY_SET_VALUE.0;
            let key = RegKey(
                SetupDiOpenDevRegKey(self.list.0, &self.data, DICS_FLAG_GLOBAL.0, 0, DIREG_DRV, access)
                    .map_err(|e| win32_code(&e))?,
            );
            let err = match value {
                Some(b) => RegSetValueExW(key.0, OVERRIDE_VALUE, 0, REG_DWORD, Some(&u32::from(b).to_le_bytes())),
                None => match RegDeleteValueW(key.0, OVERRIDE_VALUE) {
                    e if e == ERROR_FILE_NOT_FOUND => return Ok(()),
                    e => e,
                },
            };
            if err.0 == 0 {
                Ok(())
            } else {
                Err(err.0)
            }
        }
    }

    /// Redémarre le nœud (DIF_PROPERTYCHANGE). Ok(true) : Windows demande un
    /// rebranchement (une application garde la manette ouverte).
    fn restart(&self) -> Result<bool, u32> {
        unsafe {
            let params = SP_PROPCHANGE_PARAMS {
                ClassInstallHeader: SP_CLASSINSTALL_HEADER {
                    cbSize: size_of::<SP_CLASSINSTALL_HEADER>() as u32,
                    InstallFunction: DIF_PROPERTYCHANGE,
                },
                StateChange: DICS_PROPCHANGE,
                Scope: DICS_FLAG_CONFIGSPECIFIC,
                HwProfile: 0,
            };
            let data = &self.data as *const SP_DEVINFO_DATA;
            SetupDiSetClassInstallParamsW(
                self.list.0,
                Some(data),
                Some(&params.ClassInstallHeader as *const SP_CLASSINSTALL_HEADER),
                size_of::<SP_PROPCHANGE_PARAMS>() as u32,
            )
            .map_err(|e| win32_code(&e))?;
            SetupDiCallClassInstaller(DIF_PROPERTYCHANGE, self.list.0, Some(data)).map_err(|e| win32_code(&e))?;
            let mut install = SP_DEVINSTALL_PARAMS_W { cbSize: size_of::<SP_DEVINSTALL_PARAMS_W>() as u32, ..Default::default() };
            if SetupDiGetDeviceInstallParamsW(self.list.0, Some(data), &mut install).is_ok() {
                return Ok(install.Flags.0 & (DI_NEEDREBOOT.0 | DI_NEEDRESTART.0) != 0);
            }
            Ok(false)
        }
    }
}

/// Attend que le nœud soit démarré. Err(code de problème, 0 si aucun) sinon.
fn wait_started(instance_id: &str) -> Result<(), u32> {
    let id = wide(instance_id);
    let deadline = Instant::now() + RESTART_TIMEOUT;
    loop {
        let mut problem = 0u32;
        unsafe {
            let mut devinst = 0u32;
            if CM_Locate_DevNodeW(&mut devinst, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) == CR_SUCCESS {
                let mut status = CM_DEVNODE_STATUS_FLAGS(0);
                let mut prob = CM_PROB(0);
                if CM_Get_DevNode_Status(&mut status, &mut prob, devinst, 0) == CR_SUCCESS {
                    if status.contains(DN_STARTED) {
                        return Ok(());
                    }
                    if status.contains(DN_HAS_PROBLEM) {
                        problem = prob.0;
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(problem);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Démarre le service hidusbf : vérifie que Windows accepte de charger le pilote
/// (signature, intégrité de la mémoire) avant de poser le moindre filtre.
fn start_filter_service() -> Result<(), (HelperCode, u32)> {
    unsafe {
        let scm = ScHandle(
            OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT)
                .map_err(|e| (HelperCode::ServiceCannotStart, win32_code(&e)))?,
        );
        let svc = match OpenServiceW(scm.0, SERVICE_NAME, SERVICE_START | SERVICE_QUERY_STATUS) {
            Ok(h) => ScHandle(h),
            Err(e) if win32_code(&e) == ERROR_SERVICE_DOES_NOT_EXIST.0 => return Err((HelperCode::ServiceMissing, 0)),
            Err(e) => return Err((HelperCode::ServiceCannotStart, win32_code(&e))),
        };
        match StartServiceW(svc.0, None) {
            Ok(()) => Ok(()),
            Err(e) if win32_code(&e) == ERROR_SERVICE_ALREADY_RUNNING.0 => Ok(()),
            Err(e) => Err((HelperCode::ServiceCannotStart, win32_code(&e))),
        }
    }
}

fn apply(req: &HelperRequest, instance_id: &str, target_hz: u32) -> HelperOutcome {
    let outcome = |code: HelperCode| HelperOutcome::new(Some(req), code);
    // Vitesse réelle du port : le bInterval en dépend (High-Speed : 4 pour 1000 Hz).
    let Some(node) = find_controller_node(Some(instance_id)) else {
        return outcome(HelperCode::DeviceNotFound);
    };
    let Some(speed) = node.speed else {
        return outcome(HelperCode::DeviceNotFound).with_detail(node.usb_error.unwrap_or_default());
    };
    let Some(b_interval) = b_interval_for(speed, target_hz) else {
        return outcome(HelperCode::UnsupportedSpeed);
    };
    // Rien n'est modifié tant que Windows n'a pas accepté de charger le pilote.
    if let Err((code, win32)) = start_filter_service() {
        return outcome(code).with_win32(win32);
    }
    let mut dev = match OpenNode::open(instance_id) {
        Ok(d) => d,
        Err(code) => return outcome(HelperCode::DeviceNotFound).with_win32(code),
    };
    let previous = dev.filters();
    if let Err(code) = dev.set_override(Some(b_interval)) {
        return outcome(HelperCode::RegistryError).with_win32(code).with_detail("valeur bInterval");
    }
    if let Err(code) = dev.set_filters(&with_filter(&previous)) {
        let _ = dev.set_override(None);
        return outcome(HelperCode::RegistryError).with_win32(code).with_detail("LowerFilters");
    }
    match dev.restart() {
        Ok(true) => return outcome(HelperCode::ReplugNeeded),
        Ok(false) => {}
        Err(code) => return outcome(HelperCode::RestartError).with_win32(code),
    }
    match wait_started(instance_id) {
        Ok(()) => outcome(HelperCode::Applied),
        Err(0) => outcome(HelperCode::ReplugNeeded),
        Err(problem) => {
            // La manette ne démarre plus avec le filtre : retour automatique à l'origine.
            let _ = dev.set_filters(&without_filter(&previous));
            let _ = dev.set_override(None);
            let _ = dev.restart();
            let mut out = outcome(HelperCode::RolledBack);
            out.problem = problem;
            out
        }
    }
}

fn revert(req: &HelperRequest, instance_id: &str) -> HelperOutcome {
    let outcome = |code: HelperCode| HelperOutcome::new(Some(req), code);
    let mut dev = match OpenNode::open(instance_id) {
        Ok(d) => d,
        Err(code) => return outcome(HelperCode::DeviceNotFound).with_win32(code),
    };
    let filters = dev.filters();
    if has_filter(&filters) {
        if let Err(code) = dev.set_filters(&without_filter(&filters)) {
            return outcome(HelperCode::RegistryError).with_win32(code).with_detail("LowerFilters");
        }
    }
    if let Err(code) = dev.set_override(None) {
        return outcome(HelperCode::RegistryError).with_win32(code).with_detail("valeur bInterval");
    }
    match dev.restart() {
        Ok(true) => outcome(HelperCode::ReplugNeeded),
        Ok(false) => match wait_started(instance_id) {
            Ok(()) => outcome(HelperCode::Reverted),
            Err(_) => outcome(HelperCode::ReplugNeeded),
        },
        Err(code) => outcome(HelperCode::RestartError).with_win32(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sonde réelle, en lecture seule : `cargo test probe_real -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn probe_real_machine() {
        println!("{:#?}", probe());
    }
}
