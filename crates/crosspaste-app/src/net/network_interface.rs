//! Ports of Kotlin `NetworkInterfaceInfo`, `NetworkInterfaceService` (with
//! `advertiseHostInfo`), `AbstractNetworkInterfaceService`, and
//! `DesktopNetworkInterfaceService`: this machine's IPv4 addresses, and the ones discovery
//! binds.
//!
//! OS network monitors (e.g., macOS `NWPathMonitor`) push events via
//! [`NetworkInterfaceService::notify_network_change`]; `MdnsDiscovery` and the UI interface
//! picker subscribe to those events with a 500 ms debounce while keeping a periodic scan fallback.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use crosspaste_core::dto::sync::HostInfo;
use if_addrs::IfAddr;
use tokio::sync::watch;

use crate::config::{ConfigManager, ConfigValue};
use crate::pairing::lock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInterfaceInfo {
    pub name: String,
    pub network_prefix_length: i16,
    pub host_address: String,
    pub is_likely_virtual: bool,
}

impl NetworkInterfaceInfo {
    pub fn to_host_info(&self) -> HostInfo {
        HostInfo {
            network_prefix_length: self.network_prefix_length,
            host_address: self.host_address.clone(),
            last_seen: 0,
        }
    }
}

impl fmt::Display for NetworkInterfaceInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} - {}/{}",
            self.name, self.host_address, self.network_prefix_length
        )
    }
}

/// Known virtual interface name prefixes, matched case-insensitively.
const VIRTUAL_NIC_NAME_PREFIXES: &[&str] = &[
    "vmnet",
    "vmware", // VMware
    "vboxnet",
    "vbox",
    "virtualbox", // VirtualBox (on Windows, "VirtualBox Host-Only Network")
    "docker",
    "br-",
    "veth",      // Docker
    "virbr",     // libvirt/KVM
    "vethernet", // Hyper-V
    "tun",
    "tap",    // VPN tunnels
    "wsl",    // Windows Subsystem for Linux
    "ham",    // Hamachi VPN
    "pangp",  // Palo Alto GlobalProtect
    "utun",   // macOS userspace tunnels
    "awdl",   // Apple Wireless Direct Link
    "llw",    // Apple Low Latency WLAN
    "bridge", // Generic bridge
    "anpi",   // Apple Network Privacy Interface
];

/// Known virtual NIC MAC address prefixes (OUI), matched case-insensitively.
/// Port of Kotlin `AbstractNetworkInterfaceService.VIRTUAL_MAC_PREFIXES`.
const VIRTUAL_MAC_PREFIXES: &[&str] = &[
    "00:50:56", "00:0c:29", "00:05:69", // VMware
    "08:00:27", // VirtualBox
    "00:15:5d", // Hyper-V
    "02:42:",   // Docker
    "52:54:00", // QEMU/KVM
    "00:16:3e", // Xen
];

/// Wi-Fi and Ethernet name prefixes, legacy (eth0, wlan0) and systemd (enp0s3, wlp2s0).
/// `en`/`em` may collide with other names; ranking checks for virtual first.
const KNOWN_LAN_NIC_NAME_PREFIXES: &[&str] = &["eth", "en", "em", "wlan", "wlp", "wlx"];

/// Cellular interfaces never reach LAN peers, so they rank last.
const CELLULAR_NIC_NAME_PREFIXES: &[&str] = &[
    "rmnet",
    "rev_rmnet",
    "ccmni",
    "pdp_ip",
    "clat",
    "wwan",
    "wwp",
];

fn has_prefix(name: &str, prefixes: &[&str]) -> bool {
    let name = name.to_lowercase();
    prefixes.iter().any(|prefix| name.starts_with(prefix))
}

/// Kotlin `isLikelyVirtualByName`.
pub fn is_likely_virtual_by_name(name: &str) -> bool {
    has_prefix(name, VIRTUAL_NIC_NAME_PREFIXES)
}

/// Kotlin `isLikelyVirtualByMac`: matches known virtual-adapter MAC OUIs
/// (VMware, VirtualBox, Hyper-V, Docker, QEMU/KVM, Xen).
pub fn is_likely_virtual_by_mac(mac_address: &str) -> bool {
    has_prefix(mac_address, VIRTUAL_MAC_PREFIXES)
}

/// Kotlin `isLikelyVirtual`: virtual by either interface name prefix or MAC OUI.
pub fn is_likely_virtual(name: &str, mac_address: Option<&str>) -> bool {
    is_likely_virtual_by_name(name) || mac_address.is_some_and(is_likely_virtual_by_mac)
}

/// The config fields that drive which interfaces discovery binds.
#[derive(Debug, Clone)]
pub struct DiscoverySelection {
    pub enable_discovery: bool,
    /// Kotlin's `useNetworkInterfaces`: the chosen interface names, as a JSON array string.
    pub use_network_interfaces: String,
}

type Enumerate = Box<dyn Fn() -> Vec<NetworkInterfaceInfo> + Send + Sync>;

pub struct NetworkInterfaceService {
    enable_discovery: bool,
    /// `useNetworkInterfaces`, parsed once as the initial fallback when no `ConfigManager` is attached.
    chosen: Vec<String>,
    config_manager: Option<Arc<ConfigManager>>,
    enumerate: Enumerate,
    /// Monotonic counter incremented whenever the host OS reports a network change or system wake.
    network_changes_tx: watch::Sender<u64>,
    /// The last diagnostics logged, so a repeated enumeration logs nothing.
    last_logged: Mutex<Vec<String>>,
}

impl NetworkInterfaceService {
    pub fn new(selection: DiscoverySelection) -> Self {
        Self::with_enumerate(selection, Box::new(system_interfaces))
    }

    pub(crate) fn with_enumerate(selection: DiscoverySelection, enumerate: Enumerate) -> Self {
        let chosen = parse_interface_names(&selection.use_network_interfaces);
        let (network_changes_tx, _) = watch::channel(0u64);
        Self {
            enable_discovery: selection.enable_discovery,
            chosen,
            config_manager: None,
            enumerate,
            network_changes_tx,
            last_logged: Mutex::default(),
        }
    }

    /// Attaches a live [`ConfigManager`] so `enable_discovery` and `use_network_interfaces`
    /// changes take effect immediately without restarting.
    pub fn with_config_manager(mut self, config_manager: Arc<ConfigManager>) -> Self {
        self.config_manager = Some(config_manager);
        self
    }

    /// Signals that the host OS reported an interface, address, or reachability change.
    /// Subscribers (`MdnsDiscovery` and live Settings UI pickers) debounce bursts and re-read
    /// the live interface snapshot.
    pub fn notify_network_change(&self) {
        self.network_changes_tx
            .send_modify(|seq| *seq = seq.wrapping_add(1));
    }

    /// Subscribes to OS network-change notifications.
    pub fn subscribe_network_changes(&self) -> watch::Receiver<u64> {
        self.network_changes_tx.subscribe()
    }

    fn current_selection(&self) -> (bool, Vec<String>) {
        if let Some(config_manager) = &self.config_manager {
            let cfg = config_manager.current();
            return (
                cfg.enable_discovery,
                parse_interface_names(&cfg.use_network_interfaces),
            );
        }
        (self.enable_discovery, self.chosen.clone())
    }

    /// Every usable IPv4 address: up, not loopback.
    pub fn get_all_network_interface_info(&self) -> Vec<NetworkInterfaceInfo> {
        let infos = (self.enumerate)();
        let diagnostics: Vec<String> = infos
            .iter()
            .map(|info| {
                format!(
                    "Local address found, Network interface: {} address: {} \
                     networkPrefixLength: {} virtual: {}",
                    info.name,
                    info.host_address,
                    info.network_prefix_length,
                    info.is_likely_virtual
                )
            })
            .collect();
        let mut last_logged = lock(&self.last_logged);
        if *last_logged != diagnostics {
            diagnostics.iter().for_each(|line| tracing::info!("{line}"));
            *last_logged = diagnostics;
        }
        infos
    }

    pub fn get_sorted_network_interface_info(&self) -> Vec<NetworkInterfaceInfo> {
        sort_addresses(self.get_all_network_interface_info())
    }

    pub fn get_preferred_network_interface(&self) -> Option<NetworkInterfaceInfo> {
        self.get_sorted_network_interface_info().into_iter().next()
    }

    /// Read-only resolution of the interfaces discovery binds: nothing when discovery is off;
    /// the chosen interfaces when any is up; otherwise the preferred one in memory.
    pub fn get_current_use_network_interfaces(&self) -> Vec<NetworkInterfaceInfo> {
        let (enable_discovery, chosen) = self.current_selection();
        if !enable_discovery {
            return Vec::new();
        }
        let all = self.get_all_network_interface_info();
        select_interfaces(true, &chosen, all)
    }

    /// Kotlin `DesktopNetworkInterfaceService.resolveNetworkInterfaceInfos`: resolves the
    /// active discovery interfaces and, when discovery is enabled with an empty persisted
    /// `useNetworkInterfaces` list (fresh install or enabled while offline), persists the
    /// auto-selected preferred interface as the bootstrap default.
    ///
    /// Re-checks `enableDiscovery` and `useNetworkInterfaces` inside [`ConfigManager`]'s update
    /// lock before persisting so a concurrent user edit (picking another interface or disabling
    /// discovery while interfaces were being enumerated) is never overwritten.
    ///
    /// When the user has an explicit non-empty preference that is temporarily offline, this
    /// falls back to the preferred online interface **in memory only** so the preference
    /// survives the outage and heals back once the chosen interface returns.
    pub fn resolve_network_interfaces(&self) -> Vec<NetworkInterfaceInfo> {
        let (enable_discovery, chosen) = self.current_selection();
        if !enable_discovery {
            return Vec::new();
        }
        let all = self.get_all_network_interface_info();
        if chosen.is_empty() {
            let Some(preferred) = sort_addresses(all.clone()).into_iter().next() else {
                return Vec::new();
            };
            if let Some(config_manager) = &self.config_manager
                && let Ok(encoded) = serde_json::to_string(&[&preferred.name])
            {
                match config_manager.update_fields_if(
                    |cfg| {
                        cfg.enable_discovery
                            && parse_interface_names(&cfg.use_network_interfaces).is_empty()
                    },
                    &[("useNetworkInterfaces", ConfigValue::String(encoded))],
                ) {
                    Ok((true, _)) => return vec![preferred],
                    Ok((false, latest)) => {
                        return select_interfaces(
                            latest.enable_discovery,
                            &parse_interface_names(&latest.use_network_interfaces),
                            all,
                        );
                    }
                    Err(err) => {
                        tracing::warn!(%err, "Failed to persist auto-selected network interface");
                        return vec![preferred];
                    }
                }
            }
            return vec![preferred];
        }
        select_interfaces(true, &chosen, all)
    }

    /// Kotlin `SyncInfoAdvertiser.subnetMatchedHostInfo` (also `SyncResolver`'s copy): the
    /// address(es) the peer at `peer_address` can route back to, which are the interfaces
    /// discovery uses that share its subnet. Empty when none does (cross-subnet, offline).
    pub fn subnet_matched_host_info(&self, peer_address: &str) -> Vec<HostInfo> {
        self.get_current_use_network_interfaces()
            .iter()
            .map(NetworkInterfaceInfo::to_host_info)
            .filter(|host_info| host_info.filter(peer_address))
            .collect()
    }

    /// Kotlin `advertiseHostInfo`: the address(es) to give a peer that reached us at
    /// `dialed_host`. Normally the selection narrowed to that address; an interface outside
    /// the selection still answers, since the peer just proved it can route there. Nothing
    /// when discovery is off.
    pub fn advertise_host_info(&self, dialed_host: &str) -> Vec<HostInfo> {
        let dialed = |infos: Vec<NetworkInterfaceInfo>| -> Vec<HostInfo> {
            infos
                .iter()
                .filter(|info| info.host_address == dialed_host)
                .map(NetworkInterfaceInfo::to_host_info)
                .collect()
        };
        let selected = self.get_current_use_network_interfaces();
        if selected.is_empty() {
            return Vec::new();
        }
        let host_info = dialed(selected);
        if host_info.is_empty() {
            dialed(self.get_all_network_interface_info())
        } else {
            host_info
        }
    }
}

fn select_interfaces(
    enable_discovery: bool,
    chosen: &[String],
    all: Vec<NetworkInterfaceInfo>,
) -> Vec<NetworkInterfaceInfo> {
    if !enable_discovery {
        return Vec::new();
    }
    let selected: Vec<_> = all
        .iter()
        .filter(|info| chosen.contains(&info.name))
        .cloned()
        .collect();
    if selected.is_empty() {
        return sort_addresses(all).into_iter().take(1).collect();
    }
    selected
}

fn parse_interface_names(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_else(|e| {
        tracing::warn!("useNetworkInterfaces is not a JSON list of names: {e}");
        Vec::new()
    })
}

/// Kotlin `getAllNetworkInterfaceInfo` over `if-addrs`: every IPv4 address on an interface
/// that is running and not loopback. `if-addrs` checks `IFF_RUNNING` where the JDK's `isUp`
/// checks `IFF_UP`, so an interface that is up without a link (say, a disconnected cable
/// still holding a 169.254 address) is listed by Kotlin and skipped here.
fn system_interfaces() -> Vec<NetworkInterfaceInfo> {
    let interfaces = match if_addrs::get_if_addrs() {
        Ok(interfaces) => interfaces,
        Err(e) => {
            tracing::warn!("Failed to enumerate network interfaces: {e}");
            return Vec::new();
        }
    };
    let macs = interface_mac_addresses();
    interfaces
        .into_iter()
        .filter(|interface| interface.is_oper_up() && !interface.is_loopback())
        .filter_map(|interface| match interface.addr {
            IfAddr::V4(addr) => Some(NetworkInterfaceInfo {
                is_likely_virtual: is_likely_virtual(
                    &interface.name,
                    macs.get(&interface.name).map(String::as_str),
                ),
                name: interface.name,
                network_prefix_length: i16::from(addr.prefixlen),
                host_address: addr.ip.to_string(),
            }),
            IfAddr::V6(_) => None,
        })
        .collect()
}

fn format_mac_6(bytes: &[u8]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    )
}

#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "ios"
))]
fn interface_mac_addresses() -> HashMap<String, String> {
    use std::ffi::CStr;

    let mut result = HashMap::new();
    let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `getifaddrs` initializes `addrs` on success and we always pair it with `freeifaddrs`.
    if unsafe { libc::getifaddrs(&mut addrs) } != 0 || addrs.is_null() {
        return result;
    }
    let mut cur = addrs;
    while !cur.is_null() {
        // SAFETY: `cur` is a valid non-null node in the linked list returned by `getifaddrs`.
        let ifa = unsafe { &*cur };
        if !ifa.ifa_name.is_null() && !ifa.ifa_addr.is_null() {
            // SAFETY: `ifa_addr` is non-null and valid for at least `sockaddr`.
            let family = unsafe { (*ifa.ifa_addr).sa_family } as i32;
            if family == libc::AF_LINK {
                // SAFETY: `AF_LINK` addresses are `sockaddr_dl` structs.
                let sdl = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_dl) };
                if sdl.sdl_alen == 6 {
                    let nlen = usize::from(sdl.sdl_nlen);
                    // SAFETY: `sdl_data` contains `sdl_nlen` bytes of name followed by `sdl_alen`
                    // bytes of link-layer address in the kernel-allocated `ifaddrs` buffer.
                    let mac_ptr = unsafe { (sdl.sdl_data.as_ptr() as *const u8).add(nlen) };
                    let mac_bytes = unsafe { std::slice::from_raw_parts(mac_ptr, 6) };
                    let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
                        .to_string_lossy()
                        .into_owned();
                    result.insert(name, format_mac_6(mac_bytes));
                }
            }
        }
        cur = ifa.ifa_next;
    }
    // SAFETY: `addrs` was allocated by `getifaddrs`.
    unsafe { libc::freeifaddrs(addrs) };
    result
}

#[cfg(target_os = "linux")]
fn interface_mac_addresses() -> HashMap<String, String> {
    use std::ffi::CStr;

    let mut result = HashMap::new();
    let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `getifaddrs` initializes `addrs` on success and we always pair it with `freeifaddrs`.
    if unsafe { libc::getifaddrs(&mut addrs) } != 0 || addrs.is_null() {
        return result;
    }
    let mut cur = addrs;
    while !cur.is_null() {
        // SAFETY: `cur` is a valid non-null node in the linked list returned by `getifaddrs`.
        let ifa = unsafe { &*cur };
        if !ifa.ifa_name.is_null() && !ifa.ifa_addr.is_null() {
            // SAFETY: `ifa_addr` is non-null and valid for at least `sockaddr`.
            let family = unsafe { (*ifa.ifa_addr).sa_family } as i32;
            if family == libc::AF_PACKET {
                // SAFETY: `AF_PACKET` addresses are `sockaddr_ll` structs.
                let sll = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_ll) };
                if sll.sll_halen == 6 {
                    let name = unsafe { CStr::from_ptr(ifa.ifa_name) }
                        .to_string_lossy()
                        .into_owned();
                    result.insert(name, format_mac_6(&sll.sll_addr[..6]));
                }
            }
        }
        cur = ifa.ifa_next;
    }
    // SAFETY: `addrs` was allocated by `getifaddrs`.
    unsafe { libc::freeifaddrs(addrs) };
    result
}

#[cfg(windows)]
fn interface_mac_addresses() -> HashMap<String, String> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;

    let mut result = HashMap::new();
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buffer: Vec<u64> = Vec::new();
    let mut succeeded = false;
    for _ in 0..3 {
        let words = (size as usize).div_ceil(std::mem::size_of::<u64>());
        buffer.resize(words, 0);
        // SAFETY: `buffer` is 8-byte aligned and holds at least `size` bytes.
        let status = unsafe {
            GetAdaptersAddresses(
                AF_INET as u32,
                flags,
                std::ptr::null(),
                buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>(),
                &mut size,
            )
        };
        if status == NO_ERROR {
            succeeded = true;
            break;
        }
        if status != ERROR_BUFFER_OVERFLOW {
            return result;
        }
    }
    if !succeeded || size == 0 || buffer.is_empty() {
        return result;
    }
    let mut cur = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    while !cur.is_null() {
        // SAFETY: `cur` points into `buffer` populated by `GetAdaptersAddresses`.
        let adapter = unsafe { &*cur };
        if adapter.PhysicalAddressLength == 6 && !adapter.FriendlyName.is_null() {
            // SAFETY: `FriendlyName` is a NUL-terminated UTF-16 string from `GetAdaptersAddresses`.
            let mut len = 0usize;
            while unsafe { *adapter.FriendlyName.add(len) } != 0 {
                len += 1;
            }
            let wide = unsafe { std::slice::from_raw_parts(adapter.FriendlyName, len) };
            let name = String::from_utf16_lossy(wide);
            result.insert(name, format_mac_6(&adapter.PhysicalAddress[..6]));
        }
        cur = adapter.Next;
    }
    result
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "ios",
    target_os = "linux",
    windows
)))]
fn interface_mac_addresses() -> HashMap<String, String> {
    HashMap::new()
}

/// Kotlin `sortAddresses`, a stable sort for a LAN sync app: interface type, then the
/// legacy interface index, then the private range, then the smaller network, then the
/// higher last octet.
fn sort_addresses(mut addresses: Vec<NetworkInterfaceInfo>) -> Vec<NetworkInterfaceInfo> {
    addresses.sort_by(|a, b| {
        interface_type_rank(a)
            .cmp(&interface_type_rank(b))
            .then(interface_index(&a.name).cmp(&interface_index(&b.name)))
            .then(
                subnet_preference_rank(&a.host_address)
                    .cmp(&subnet_preference_rank(&b.host_address)),
            )
            .then(b.network_prefix_length.cmp(&a.network_prefix_length))
            .then(last_octet(&b.host_address).cmp(&last_octet(&a.host_address)))
    });
    addresses
}

/// Known Wi-Fi/Ethernet first, unknown next, virtual after, cellular last.
fn interface_type_rank(info: &NetworkInterfaceInfo) -> u8 {
    if has_prefix(&info.name, CELLULAR_NIC_NAME_PREFIXES) {
        3
    } else if info.is_likely_virtual {
        2
    } else if has_prefix(&info.name, KNOWN_LAN_NIC_NAME_PREFIXES) {
        0
    } else {
        1
    }
}

/// The trailing index of a legacy `<letters><digits>` name (eth1 → 1). systemd names
/// (enp0s3) embed bus numbers, not indexes, and count as 0.
fn interface_index(name: &str) -> i64 {
    let letters = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &name[letters.len()..];
    if letters.is_empty() || digits.is_empty() || !letters.chars().all(|c| c.is_ascii_alphabetic())
    {
        return 0;
    }
    digits.parse().unwrap_or(0)
}

/// 192.168.x < 172.16-31.x < 10.x < anything else.
fn subnet_preference_rank(host_address: &str) -> u8 {
    let mut octets = host_address
        .split('.')
        .map(|octet| octet.parse::<u32>().ok());
    match (octets.next().flatten(), octets.next().flatten()) {
        (Some(192), Some(168)) => 0,
        (Some(172), Some(16..=31)) => 1,
        (Some(10), _) => 2,
        _ => 3,
    }
}

fn last_octet(host_address: &str) -> i64 {
    host_address
        .rsplit('.')
        .next()
        .and_then(|octet| octet.parse().ok())
        .unwrap_or(i64::MIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nic(name: &str, prefix: i16, address: &str) -> NetworkInterfaceInfo {
        NetworkInterfaceInfo {
            name: name.into(),
            network_prefix_length: prefix,
            host_address: address.into(),
            is_likely_virtual: is_likely_virtual_by_name(name),
        }
    }

    fn names(sorted: &[NetworkInterfaceInfo]) -> Vec<&str> {
        sorted.iter().map(|info| info.name.as_str()).collect()
    }

    fn sorted(infos: Vec<NetworkInterfaceInfo>) -> Vec<String> {
        names(&sort_addresses(infos))
            .into_iter()
            .map(String::from)
            .collect()
    }

    fn service(
        enable_discovery: bool,
        chosen: &str,
        all: Vec<NetworkInterfaceInfo>,
    ) -> NetworkInterfaceService {
        NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery,
                use_network_interfaces: chosen.into(),
            },
            Box::new(move || all.clone()),
        )
    }

    #[test]
    fn display_and_host_info() {
        let info = nic("en0", 24, "192.168.1.5");
        assert_eq!(info.to_string(), "en0 - 192.168.1.5/24");
        assert_eq!(info.to_host_info().network_prefix_length, 24);
        assert_eq!(info.to_host_info().host_address, "192.168.1.5");
    }

    /// Kotlin `VirtualNetworkInterfaceDetectionTest` (the name half).
    #[test]
    fn virtual_interfaces_are_detected_by_name() {
        for name in [
            "vmnet8",
            "VMware Network Adapter",
            "vboxnet0",
            "VirtualBox Host-Only Network",
            "docker0",
            "br-1234",
            "veth12",
            "vEthernet (WSL)",
            "utun3",
            "awdl0",
            "llw0",
            "tun0",
            "tap0",
            "virbr0",
            "ham0",
            "anpi0",
            "bridge100",
        ] {
            assert!(is_likely_virtual_by_name(name), "{name}");
        }
        for name in [
            "en0", "eth0", "wlan0", "enp0s3", "wlp2s0", "Wi-Fi", "Ethernet",
        ] {
            assert!(!is_likely_virtual_by_name(name), "{name}");
        }
    }

    /// Kotlin `NetworkInterfaceSortingTest`.
    #[test]
    fn sorting_prefers_lan_then_index_then_address() {
        assert_eq!(
            sorted(vec![
                nic("vmnet8", 24, "192.168.200.1"),
                nic("eth0", 24, "192.168.1.100")
            ]),
            ["eth0", "vmnet8"]
        );
        assert_eq!(
            sorted(vec![
                nic("vmnet8", 24, "192.168.200.100"),
                nic("eth0", 16, "10.0.0.50")
            ]),
            ["eth0", "vmnet8"]
        );
        assert_eq!(
            sorted(vec![
                nic("wlan0", 16, "10.0.0.200"),
                nic("en0", 24, "192.168.1.100"),
                nic("eth0", 24, "192.168.1.50")
            ]),
            ["en0", "eth0", "wlan0"]
        );
        assert_eq!(
            sorted(vec![
                nic("vmnet1", 24, "192.168.100.1"),
                nic("docker0", 16, "172.17.0.1")
            ]),
            ["docker0", "vmnet1"]
        );
        assert_eq!(
            sorted(vec![
                nic("vmnet1", 24, "192.168.100.1"),
                nic("vmnet8", 24, "192.168.200.1"),
                nic("docker0", 16, "172.17.0.1"),
                nic("wlan0", 24, "192.168.1.50"),
            ])[0],
            "wlan0"
        );
        assert_eq!(
            sorted(vec![
                nic("rmnet_data4", 30, "10.123.45.6"),
                nic("wlan0", 24, "192.168.1.50")
            ]),
            ["wlan0", "rmnet_data4"]
        );
        assert_eq!(
            sorted(vec![
                nic("rmnet0", 32, "10.8.0.2"),
                nic("eth0", 24, "192.168.1.50")
            ])[0],
            "eth0"
        );
        assert_eq!(
            sorted(vec![
                nic("rmnet_data4", 30, "10.123.45.6"),
                nic("vmnet8", 24, "192.168.200.1"),
                nic("ppp0", 24, "192.168.5.2")
            ]),
            ["ppp0", "vmnet8", "rmnet_data4"]
        );
        assert_eq!(
            sorted(vec![
                nic("eth1", 24, "192.168.1.100"),
                nic("eth0", 24, "192.168.1.50")
            ]),
            ["eth0", "eth1"]
        );
        let (eth0, wlan0) = (
            nic("eth0", 24, "192.168.1.10"),
            nic("wlan0", 24, "192.168.1.20"),
        );
        assert_eq!(sorted(vec![eth0.clone(), wlan0.clone()])[0], "wlan0");
        assert_eq!(sorted(vec![wlan0, eth0])[0], "wlan0");
        assert_eq!(
            sorted(vec![
                nic("eth1", 24, "10.20.30.40"),
                nic("wlan0", 24, "192.168.1.50")
            ])[0],
            "wlan0"
        );
        assert_eq!(
            sorted(vec![
                nic("wlan0", 24, "10.0.0.50"),
                nic("eth0", 24, "192.168.1.60")
            ])[0],
            "eth0"
        );
        assert_eq!(
            sorted(vec![
                nic("rmnet_data4", 30, "10.123.45.6"),
                nic("wlp2s0", 24, "192.168.1.50")
            ])[0],
            "wlp2s0"
        );
        assert_eq!(
            sorted(vec![
                nic("eth0", 24, "192.168.1.10"),
                nic("enp0s3", 24, "192.168.1.90")
            ]),
            ["enp0s3", "eth0"]
        );
        assert_eq!(
            sorted(vec![
                nic("wlp2s0", 24, "192.168.1.40"),
                nic("enp3s0", 24, "192.168.1.80")
            ])[0],
            "enp3s0"
        );
        assert!(sorted(Vec::new()).is_empty());
        assert_eq!(
            sorted(vec![
                nic("vEthernet", 24, "172.28.0.1"),
                nic("vmnet1", 24, "192.168.80.1"),
                nic("vmnet8", 24, "192.168.200.1"),
                nic("eth3", 24, "192.168.1.105"),
            ])[0],
            "eth3"
        );
    }

    /// Kotlin `DesktopNetworkInterfaceServiceSelfHealingTest`, for one resolution.
    #[test]
    fn the_selection_follows_the_config() {
        let all = vec![nic("en0", 24, "192.168.1.5"), nic("en1", 24, "10.0.0.5")];
        let current = |enabled, chosen| {
            names(&service(enabled, chosen, all.clone()).get_current_use_network_interfaces())
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        };
        assert_eq!(current(true, r#"["en1"]"#), ["en1"]);
        // Nothing chosen, or the chosen interface is gone: the preferred one, in memory.
        assert_eq!(current(true, "[]"), ["en0"]);
        assert_eq!(current(true, r#"["en9"]"#), ["en0"]);
        // Discovery off binds nothing, even while online.
        assert!(current(false, r#"["en0"]"#).is_empty());
        assert!(
            service(true, "[]", Vec::new())
                .get_current_use_network_interfaces()
                .is_empty()
        );
    }

    /// Kotlin `AdvertiseHostInfoTest`.
    #[test]
    fn advertises_the_dialed_address() {
        let all = vec![
            nic("en0", 24, "192.168.1.5"),
            nic("bridge100", 24, "192.168.2.1"),
        ];
        let selected = service(true, r#"["en0"]"#, all.clone());
        let addresses = |host_info: Vec<HostInfo>| {
            host_info
                .into_iter()
                .map(|h| h.host_address)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            addresses(selected.advertise_host_info("192.168.1.5")),
            ["192.168.1.5"]
        );
        assert_eq!(
            addresses(selected.advertise_host_info("192.168.2.1")),
            ["192.168.2.1"]
        );
        assert!(selected.advertise_host_info("10.9.9.9").is_empty());
        assert!(
            service(false, r#"["en0"]"#, all)
                .advertise_host_info("192.168.1.5")
                .is_empty()
        );
    }

    #[test]
    fn follows_live_config_changes_for_enable_discovery_and_interfaces() {
        use crate::config::{AppConfig, ConfigManager, ConfigValue};

        let dir = tempfile::tempdir().unwrap();
        let initial = AppConfig {
            enable_discovery: false,
            use_network_interfaces: r#"["en0"]"#.into(),
            ..AppConfig::default()
        };
        let cm = Arc::new(ConfigManager::for_user_dir(dir.path(), initial.clone()));
        let all = vec![
            nic("en0", 24, "192.168.1.10"),
            nic("en1", 24, "192.168.1.20"),
        ];
        let svc = NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: initial.enable_discovery,
                use_network_interfaces: initial.use_network_interfaces,
            },
            Box::new(move || all.clone()),
        )
        .with_config_manager(cm.clone());

        assert!(svc.get_current_use_network_interfaces().is_empty());
        assert!(svc.advertise_host_info("192.168.1.10").is_empty());

        cm.update_fields(&[("enableDiscovery", ConfigValue::Bool(true))])
            .unwrap();
        assert_eq!(
            svc.get_current_use_network_interfaces()
                .iter()
                .map(|i| i.name.as_str())
                .collect::<Vec<_>>(),
            ["en0"]
        );
        assert_eq!(svc.advertise_host_info("192.168.1.10").len(), 1);

        cm.update_fields(&[(
            "useNetworkInterfaces",
            ConfigValue::String(r#"["en1"]"#.into()),
        )])
        .unwrap();
        assert_eq!(
            svc.get_current_use_network_interfaces()
                .iter()
                .map(|i| i.name.as_str())
                .collect::<Vec<_>>(),
            ["en1"]
        );

        cm.update_fields(&[("enableDiscovery", ConfigValue::Bool(false))])
            .unwrap();
        assert!(svc.get_current_use_network_interfaces().is_empty());
        assert!(svc.advertise_host_info("192.168.1.20").is_empty());
    }

    #[test]
    fn resolve_persists_bootstrap_default_and_preserves_offline_user_preference() {
        use std::sync::Mutex as StdMutex;

        use crate::config::{AppConfig, ConfigManager, ConfigValue};

        let dir = tempfile::tempdir().unwrap();
        let initial = AppConfig {
            enable_discovery: true,
            use_network_interfaces: "[]".into(),
            ..AppConfig::default()
        };
        let cm = Arc::new(ConfigManager::for_user_dir(dir.path(), initial.clone()));
        let live = Arc::new(StdMutex::new(Vec::<NetworkInterfaceInfo>::new()));
        let live_reader = live.clone();
        let svc = NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: initial.enable_discovery,
                use_network_interfaces: initial.use_network_interfaces,
            },
            Box::new(move || live_reader.lock().unwrap().clone()),
        )
        .with_config_manager(cm.clone());

        // Offline at cold start: nothing bound and preference stays empty.
        assert!(svc.resolve_network_interfaces().is_empty());
        assert_eq!(cm.current().use_network_interfaces, "[]");

        // Network appears: auto-selects preferred interface and persists bootstrap default.
        *live.lock().unwrap() = vec![nic("en0", 24, "192.168.1.5"), nic("en5", 24, "10.0.0.5")];
        assert_eq!(names(&svc.resolve_network_interfaces()), ["en0"]);
        assert_eq!(cm.current().use_network_interfaces, r#"["en0"]"#);

        // User explicitly picks en5; when en5 goes offline, fall back to en0 in memory WITHOUT
        // clobbering the persisted preference.
        cm.update_fields(&[(
            "useNetworkInterfaces",
            ConfigValue::String(r#"["en5"]"#.into()),
        )])
        .unwrap();
        assert_eq!(names(&svc.resolve_network_interfaces()), ["en5"]);

        *live.lock().unwrap() = vec![nic("en0", 24, "192.168.1.5")];
        assert_eq!(names(&svc.resolve_network_interfaces()), ["en0"]);
        assert_eq!(cm.current().use_network_interfaces, r#"["en5"]"#);

        // en5 returns: heals back to user's explicit choice.
        *live.lock().unwrap() = vec![nic("en0", 24, "192.168.1.5"), nic("en5", 24, "10.0.0.5")];
        assert_eq!(names(&svc.resolve_network_interfaces()), ["en5"]);

        // Discovery turned off with empty selection: binds nothing and does not persist.
        cm.update_fields(&[
            ("useNetworkInterfaces", ConfigValue::String("[]".into())),
            ("enableDiscovery", ConfigValue::Bool(false)),
        ])
        .unwrap();
        assert!(svc.resolve_network_interfaces().is_empty());
        assert_eq!(cm.current().use_network_interfaces, "[]");
    }

    #[test]
    fn resolve_does_not_overwrite_concurrent_user_selection_or_disable_during_enumeration() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use crate::config::{AppConfig, ConfigManager, ConfigValue};

        // Case 1: user selects ["en5"] while resolve_network_interfaces() is enumerating.
        let dir = tempfile::tempdir().unwrap();
        let initial = AppConfig {
            enable_discovery: true,
            use_network_interfaces: "[]".into(),
            ..AppConfig::default()
        };
        let cm = Arc::new(ConfigManager::for_user_dir(dir.path(), initial.clone()));
        let cm_for_enum = cm.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_enum = calls.clone();
        let svc = NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: initial.enable_discovery,
                use_network_interfaces: initial.use_network_interfaces,
            },
            Box::new(move || {
                if calls_for_enum.fetch_add(1, Ordering::SeqCst) == 0 {
                    cm_for_enum
                        .update_fields(&[(
                            "useNetworkInterfaces",
                            ConfigValue::String(r#"["en5"]"#.into()),
                        )])
                        .unwrap();
                }
                vec![nic("en0", 24, "192.168.1.5"), nic("en5", 24, "10.0.0.5")]
            }),
        )
        .with_config_manager(cm.clone());

        assert_eq!(names(&svc.resolve_network_interfaces()), ["en5"]);
        assert_eq!(cm.current().use_network_interfaces, r#"["en5"]"#);

        // Case 2: user disables discovery while resolve_network_interfaces() is enumerating.
        let dir2 = tempfile::tempdir().unwrap();
        let cm2 = Arc::new(ConfigManager::for_user_dir(
            dir2.path(),
            AppConfig {
                enable_discovery: true,
                use_network_interfaces: "[]".into(),
                ..AppConfig::default()
            },
        ));
        let cm2_for_enum = cm2.clone();
        let calls2 = Arc::new(AtomicUsize::new(0));
        let calls2_for_enum = calls2.clone();
        let svc2 = NetworkInterfaceService::with_enumerate(
            DiscoverySelection {
                enable_discovery: true,
                use_network_interfaces: "[]".into(),
            },
            Box::new(move || {
                if calls2_for_enum.fetch_add(1, Ordering::SeqCst) == 0 {
                    cm2_for_enum
                        .update_fields(&[
                            ("useNetworkInterfaces", ConfigValue::String("[]".into())),
                            ("enableDiscovery", ConfigValue::Bool(false)),
                        ])
                        .unwrap();
                }
                vec![nic("en0", 24, "192.168.1.5")]
            }),
        )
        .with_config_manager(cm2.clone());

        assert!(svc2.resolve_network_interfaces().is_empty());
        assert!(!cm2.current().enable_discovery);
        assert_eq!(cm2.current().use_network_interfaces, "[]");
    }

    #[test]
    fn notify_network_change_increments_subscribers() {
        let svc = service(true, "[]", Vec::new());
        let mut rx = svc.subscribe_network_changes();
        assert_eq!(*rx.borrow_and_update(), 0);
        svc.notify_network_change();
        assert!(rx.has_changed().unwrap());
        assert_eq!(*rx.borrow_and_update(), 1);
    }

    #[test]
    fn this_machine_enumerates_ipv4_only() {
        for info in system_interfaces() {
            assert!(
                info.host_address.parse::<std::net::Ipv4Addr>().is_ok(),
                "{info}"
            );
            assert!(!info.host_address.starts_with("127."), "{info}");
        }
    }

    #[test]
    fn virtual_mac_oui_detection_covers_all_hypervisors_and_ranks_below_physical() {
        for mac in [
            "00:50:56:aa:bb:cc",
            "00:0C:29:11:22:33",
            "00:05:69:01:02:03",
            "08:00:27:ab:cd:ef",
            "00:15:5D:00:01:02",
            "02:42:ac:11:00:02",
            "52:54:00:12:34:56",
            "00:16:3e:77:88:99",
        ] {
            assert!(is_likely_virtual_by_mac(mac), "{mac} must be virtual");
            assert!(is_likely_virtual("en0", Some(mac)), "{mac} overrides en0");
        }
        assert!(!is_likely_virtual_by_mac("a4:83:e7:11:22:33"));
        assert!(!is_likely_virtual("en0", Some("a4:83:e7:11:22:33")));

        let virtual_en0 = NetworkInterfaceInfo {
            name: "en0".into(),
            network_prefix_length: 24,
            host_address: "192.168.1.10".into(),
            is_likely_virtual: is_likely_virtual("en0", Some("08:00:27:00:00:01")),
        };
        let physical_en1 = NetworkInterfaceInfo {
            name: "en1".into(),
            network_prefix_length: 24,
            host_address: "192.168.1.20".into(),
            is_likely_virtual: is_likely_virtual("en1", Some("a4:83:e7:11:22:33")),
        };
        assert_eq!(sorted(vec![virtual_en0, physical_en1]), ["en1", "en0"]);
    }
}
