// Copyright 2026 hrzlgnm
// SPDX-License-Identifier: MIT

//! Wire types for the mDNS discovery events and commands.
//!
//! The JSON shapes intentionally match the `mdns-browser` boundary types so
//! existing frontends port without payload changes: microsecond timestamps
//! travel as strings, structs use camelCase.

use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    fmt::Display,
    net::IpAddr,
    time::SystemTime,
};

pub type ServiceTypes = Vec<String>;

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct TxtRecord {
    pub key: String,
    pub val: Option<String>,
}

impl Display for TxtRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.val.is_none() {
            write!(f, "{}", self.key)
        } else {
            write!(f, "{}={}", self.key, self.val.clone().expect("To exist"))
        }
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct InterfaceScope {
    pub name: String,
    pub index: u32,
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScopedAddr {
    pub addr: IpAddr,
    pub interfaces: BTreeSet<InterfaceScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_id: Option<String>,
}

impl From<IpAddr> for ScopedAddr {
    fn from(addr: IpAddr) -> Self {
        ScopedAddr {
            addr,
            interfaces: BTreeSet::new(),
            scope_id: None,
        }
    }
}

impl Display for ScopedAddr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(name) = &self.scope_id {
            write!(f, "{}%{}", self.addr, name)
        } else if self.interfaces.is_empty() {
            write!(f, "{}", self.addr)
        } else {
            let interface_names: Vec<&str> =
                self.interfaces.iter().map(|i| i.name.as_str()).collect();
            write!(f, "{} via {}", self.addr, interface_names.join(", "))
        }
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct ResolvedService {
    /// Readable instance fullname: the unescaped instance name, a `.`,
    /// and the service type in wire case (e.g.
    /// `L.A.R.A Hub._lara._tcp.local.`), unlike the lowercased
    /// `service_type`. Matches [`ServiceRemovedEvent::instance_name`] for
    /// the same instance and is the form the `plugin:mdns|verify` command
    /// expects. The instance name may itself contain dots, so don't split
    /// it at the first one.
    pub instance_fullname: String,
    pub service_type: String,
    pub hostname: String,
    pub port: u16,
    pub addresses: Vec<ScopedAddr>,
    /// The browsed subtype, or `None` when the primary service type was
    /// browsed, even if the instance has subtypes (see `live_subtypes`).
    pub subtype: Option<String>,
    /// All subtypes of the instance received so far (e.g.
    /// `_printer._sub._http._tcp.local.`), lowercased and sorted. The
    /// instance is resolved again when a subtype is added or removed.
    pub live_subtypes: BTreeSet<String>,
    pub txt: Vec<TxtRecord>,
    #[serde(with = "serde_with::As::<serde_with::DisplayFromStr>")]
    pub updated_at_micros: u64,
    pub dead: bool,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkInterface {
    pub name: String,
    pub addresses: Vec<String>,
    pub enabled: bool,
}

/// Event emitted when the set of mDNS-capable network interfaces changes.
#[derive(Deserialize, Serialize, PartialEq, Eq, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct InterfacesChangedEvent {
    pub interfaces: Vec<NetworkInterface>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Clone, Debug)]
pub struct MetricsChangedEvent {
    pub metrics: HashMap<String, i64>,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct ServiceResolvedEvent {
    pub service: ResolvedService,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct ServiceTypeFoundEvent {
    pub service_type: String,
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct ServiceRemovedEvent {
    /// The removed instance's readable fullname, in the same form as
    /// [`ResolvedService::instance_fullname`], not the bare instance name.
    pub instance_name: String,
    #[serde(with = "serde_with::As::<serde_with::DisplayFromStr>")]
    pub at_micros: u64,
}

/// The daemon's status, as reported in `daemon-status-changed`.
///
/// Mirrors `mdns_sd::DaemonStatus`, whose types are not serializable.
/// Serialized as an object tagged by `status`: `running` or `shutdown`.
#[derive(Deserialize, Serialize, Clone, Eq, PartialEq, Debug)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DaemonStatus {
    /// The daemon runs, with at least one of its multicast sockets bound.
    Running(RunningState),
    /// The daemon has stopped; discovery is no longer possible.
    Shutdown,
}

/// The local setup of a running daemon: its multicast sockets and the
/// interfaces it uses.
#[derive(Deserialize, Serialize, Clone, Eq, PartialEq, Debug)]
pub struct RunningState {
    pub ipv4_socket: SocketState,
    pub ipv6_socket: SocketState,
    /// Ordered by interface index.
    pub enabled_interfaces: Vec<EnabledInterface>,
}

/// The state of the multicast socket of one IP version.
#[derive(Deserialize, Serialize, Clone, Eq, PartialEq, Debug)]
pub struct SocketState {
    pub bound: bool,
    pub bind_error: Option<String>,
}

/// A network interface enabled in the daemon.
#[derive(Deserialize, Serialize, Clone, Eq, PartialEq, Debug)]
pub struct EnabledInterface {
    pub name: String,
    pub index: u32,
    /// `None` when the daemon has no IPv4 address on the interface.
    pub ipv4: Option<Membership>,
    /// `None` when the daemon has no IPv6 address on the interface.
    pub ipv6: Option<Membership>,
}

/// The multicast group membership of one IP version on an interface.
#[derive(Deserialize, Serialize, Clone, Eq, PartialEq, Debug)]
pub struct Membership {
    /// Sorted by numeric value.
    pub addresses: Vec<IpAddr>,
    pub joined: bool,
    /// The error from the last failed join; the daemon retries at its
    /// next IP check.
    pub join_error: Option<String>,
}

/// Event emitted when the daemon's status changes.
#[derive(Deserialize, Serialize, Clone, Eq, PartialEq, Debug)]
pub struct DaemonStatusChangedEvent {
    pub status: DaemonStatus,
}

#[derive(Deserialize, Serialize, Clone, Eq, PartialEq, Debug)]
pub struct ProtocolFlags {
    pub ipv4: bool,
    pub ipv6: bool,
}

impl Default for ProtocolFlags {
    fn default() -> Self {
        Self {
            ipv4: true,
            ipv6: true,
        }
    }
}

/// States of the Android `localNetwork` permission alias, as reported by
/// the native plugin layer.
#[derive(Deserialize, Serialize, Clone, Eq, PartialEq, Debug)]
#[serde(rename_all = "kebab-case")]
pub enum LocalNetworkState {
    Granted,
    Denied,
    Prompt,
    PromptWithRationale,
}

impl LocalNetworkState {
    /// Parses a state string from the native layer (`granted`, `denied`,
    /// `prompt`, `prompt-with-rationale`); unknown values deny.
    pub fn parse(state: &str) -> Self {
        match state {
            "granted" => Self::Granted,
            "denied" => Self::Denied,
            "prompt" => Self::Prompt,
            "prompt-with-rationale" => Self::PromptWithRationale,
            _ => Self::Denied,
        }
    }

    pub fn is_granted(&self) -> bool {
        matches!(self, Self::Granted)
    }
}

pub fn timestamp_micros() -> u64 {
    let now = SystemTime::now();
    let since_epoch = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();

    since_epoch.as_secs() * 1_000_000 + u64::from(since_epoch.subsec_micros())
}

fn string_with_control_characters_escaped(input: String) -> String {
    input
        .chars()
        .map(|ch| {
            if ch.is_control() {
                format!(r"\u{:04x}", ch as u32)
            } else {
                ch.to_string()
            }
        })
        .collect()
}

pub fn bytes_option_to_string_option_with_escaping(maybe_bytes: Option<&[u8]>) -> Option<String> {
    maybe_bytes.map(|bytes| match String::from_utf8(bytes.to_vec()) {
        Ok(utf8_string) => string_with_control_characters_escaped(utf8_string),
        Err(_) => byte_array_hexlified(bytes),
    })
}

fn byte_array_hexlified(byte_array: &[u8]) -> String {
    byte_array
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<String>>()
        .join("")
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum MdnsError {
    #[error("The trailing dot is missing")]
    MissingTrailingDot,
    #[error("The service type label is not well formed")]
    InvalidService,
    #[error("The service sub type label is not well formed")]
    InvalidSubType,
    #[error("The service sub label is invalid, expected `_sub`")]
    InvalidSublabel,
    #[error("The protocol is invalid, expected `_tcp` or `_udp`")]
    InvalidProtocol,
    #[error("The domain is invalid, expected `.local.`")]
    InvalidDomain,
    #[error("The service type format is incorrect, expected to contain 3 or 5 parts")]
    IncorrectFormat,
}

#[derive(PartialEq, Eq, Debug)]
pub enum MdnsLabelType {
    ServiceType,
    SubType,
}

/// Validates one DNS label of a service type (`_http`) or subtype (`_printer`).
fn check_mdns_label(label: &str, is_subtype: bool) -> Result<MdnsLabelType, MdnsError> {
    let valid_dns_chars = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let error = if is_subtype {
        MdnsError::InvalidSubType
    } else {
        MdnsError::InvalidService
    };

    if !label.starts_with('_') {
        return Err(error);
    }

    let label_content = &label[1..];

    // Ensure the label content doesn't start with an underscore
    if label_content.starts_with('_') {
        return Err(error);
    }

    // Ensure the label content doesn't end with an underscore
    if label_content.ends_with('_') {
        return Err(error);
    }

    if !label_content.chars().all(valid_dns_chars) {
        return Err(error);
    }

    // Ensure no double hyphens are present
    if label_content.contains("--") {
        return Err(error);
    }

    // Ensure the label does not start or end with a hyphen
    if label_content.starts_with('-') || label_content.ends_with('-') {
        return Err(error);
    }

    if is_subtype {
        Ok(MdnsLabelType::SubType)
    } else {
        Ok(MdnsLabelType::ServiceType)
    }
}

/// Validates a fully qualified service type (`_http._tcp.local.`) or
/// subtype (`_printer._sub._http._tcp.local.`).
///
/// Fixed tokens (`_tcp`/`_udp`, `_sub`, `local`) match without regard to
/// ASCII case since DNS labels are case-insensitive; service and subtype
/// labels keep wire case here and are lowercased by the caller.
pub fn check_service_type_fully_qualified(service_type: &str) -> Result<MdnsLabelType, MdnsError> {
    // The service type must end with a trailing dot
    if !service_type.ends_with('.') {
        return Err(MdnsError::MissingTrailingDot);
    }

    // Remove the trailing dot for validation purposes
    let service_type = service_type.strip_suffix('.').expect("To end with .");

    // Split into parts based on dots
    let parts: Vec<&str> = service_type.split('.').collect();

    // Validate the number of parts for formats:
    // 1) _service._protocol.local
    // 2) _subtype._sub._service._protocol.local
    if parts.len() != 3 && parts.len() != 5 {
        return Err(MdnsError::IncorrectFormat);
    }

    let domain = parts.last().expect("To have a domain"); // Domain is always the last component
    let protocol = parts[parts.len() - 2]; // Protocol is the second-to-last component

    // Validate protocol name (must be either _tcp or _udp).
    // Fixed tokens are DNS labels and therefore case-insensitive.
    if !protocol.eq_ignore_ascii_case("_tcp") && !protocol.eq_ignore_ascii_case("_udp") {
        return Err(MdnsError::InvalidProtocol);
    }

    // Validate domain (must be "local").
    if !domain.eq_ignore_ascii_case("local") {
        return Err(MdnsError::InvalidDomain);
    }

    // Validate service name
    let service = if parts.len() == 3 { parts[0] } else { parts[2] };
    check_mdns_label(service, false)?;

    // Validate optional subtype if present
    if parts.len() == 5 {
        let sub_label = parts[1];
        let sub_type = parts[0];

        // Ensure the second part is "_sub" (case-insensitive DNS label).
        if !sub_label.eq_ignore_ascii_case("_sub") {
            return Err(MdnsError::InvalidSublabel);
        }

        return check_mdns_label(sub_type, true);
    }

    Ok(MdnsLabelType::ServiceType)
}

/// Lowercase canonical form of a validated service type.
///
/// DNS labels are case-insensitive (RFC 6762/6763) but `mdns-sd`
/// matches browse keys exactly, so browsing `_Http._tcp.local.`
/// would miss the results for `_http._tcp.local.`. Canonicalize
/// every service type before browsing, deduping, or emitting it.
pub fn normalize_service_type(service_type: &str) -> Result<String, MdnsError> {
    let trimmed = service_type.trim();
    check_service_type_fully_qualified(trimmed)?;
    Ok(trimmed.to_ascii_lowercase())
}

/// Lowercases a wire service-type or subtype to its canonical form.
///
/// DNS labels are case-insensitive (RFC 6762/6763) but frontends group
/// by these strings, so wire case would split results. Instance
/// fullnames and hostnames are intentionally left untouched for display.
pub fn canonicalize_wire_type(service_type: &str) -> String {
    service_type.to_ascii_lowercase()
}

/// Converts an instance fullname as `mdns-sd` reports it, with `.` and
/// `\` in the instance name escaped, into the readable form the plugin
/// emits: the unescaped instance name, a `.`, and the service type in
/// wire case.
///
/// Resolved and removed instances must both go through this function so
/// frontends can match a removal to its resolution by string equality.
/// A fullname without an unescaped dot is returned unchanged.
pub(crate) fn unescape_instance_fullname(reported: &str) -> String {
    match service_type_of_reported_fullname(reported) {
        Some(ty_domain) => mdns_sd::instance_name_unescaped(reported) + "." + ty_domain,
        None => reported.to_string(),
    }
}

/// Returns the part of a reported fullname after its first unescaped
/// dot. Escapes are recognized exactly as
/// [`mdns_sd::instance_name_unescaped`] does, so both split at the same
/// dot.
fn service_type_of_reported_fullname(reported: &str) -> Option<&str> {
    let mut chars = reported.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '\\' => {
                if matches!(chars.peek(), Some((_, '.' | '\\'))) {
                    chars.next();
                }
            }
            '.' => return Some(&reported[idx + 1..]),
            _ => {}
        }
    }
    None
}

/// Converts a fullname emitted by [`unescape_instance_fullname`] back into the form
/// `mdns-sd` expects, so frontends can pass emitted names to `verify`.
///
/// The last three labels are the service type, which never contains an
/// escaped dot; the rest is the instance name, whose `\` and `.` are
/// escaped again. A name that does not end in a valid service type is
/// returned unchanged.
pub(crate) fn escape_instance_fullname(emitted: &str) -> String {
    let Some(without_root) = emitted.strip_suffix('.') else {
        return emitted.to_string();
    };
    let mut labels = without_root.rsplitn(4, '.');
    let (Some(domain), Some(protocol), Some(service), Some(instance)) =
        (labels.next(), labels.next(), labels.next(), labels.next())
    else {
        return emitted.to_string();
    };
    let ty_domain = format!("{service}.{protocol}.{domain}.");
    if check_service_type_fully_qualified(&ty_domain) != Ok(MdnsLabelType::ServiceType) {
        return emitted.to_string();
    }
    let instance = instance.replace('\\', r"\\").replace('.', r"\.");
    format!("{instance}.{ty_domain}")
}

#[cfg(test)]
mod local_network_state_tests {
    use super::LocalNetworkState;

    #[test]
    fn test_parse_known_states_round_trip() {
        assert_eq!(
            LocalNetworkState::parse("granted"),
            LocalNetworkState::Granted
        );
        assert_eq!(
            LocalNetworkState::parse("denied"),
            LocalNetworkState::Denied
        );
        assert_eq!(
            LocalNetworkState::parse("prompt"),
            LocalNetworkState::Prompt
        );
        assert_eq!(
            LocalNetworkState::parse("prompt-with-rationale"),
            LocalNetworkState::PromptWithRationale
        );
    }

    #[test]
    fn test_parse_unknown_state_denies() {
        assert_eq!(
            LocalNetworkState::parse("granted-ish"),
            LocalNetworkState::Denied
        );
        assert_eq!(LocalNetworkState::parse(""), LocalNetworkState::Denied);
    }

    #[test]
    fn test_only_granted_is_granted() {
        assert!(LocalNetworkState::Granted.is_granted());
        assert!(!LocalNetworkState::Denied.is_granted());
        assert!(!LocalNetworkState::Prompt.is_granted());
        assert!(!LocalNetworkState::PromptWithRationale.is_granted());
    }
}

#[cfg(test)]
mod service_type_tests {
    use super::{
        canonicalize_wire_type, check_service_type_fully_qualified, normalize_service_type,
        MdnsError, MdnsLabelType,
    };

    #[test]
    fn test_valid_service_type_is_accepted() {
        assert_eq!(
            check_service_type_fully_qualified("_http._tcp.local."),
            Ok(MdnsLabelType::ServiceType)
        );
    }

    #[test]
    fn test_mixed_case_service_type_is_accepted() {
        assert_eq!(
            check_service_type_fully_qualified("_Http._tcp.local."),
            Ok(MdnsLabelType::ServiceType)
        );
        assert_eq!(
            check_service_type_fully_qualified("_http._TCP.local."),
            Ok(MdnsLabelType::ServiceType)
        );
        assert_eq!(
            check_service_type_fully_qualified("_http._tcp.LOCAL."),
            Ok(MdnsLabelType::ServiceType)
        );
        assert_eq!(
            check_service_type_fully_qualified("_HTTP._TCP.LOCAL."),
            Ok(MdnsLabelType::ServiceType)
        );
    }

    #[test]
    fn test_mixed_case_subtype_is_accepted() {
        assert_eq!(
            check_service_type_fully_qualified("_printer._SUB._http._tcp.local."),
            Ok(MdnsLabelType::SubType)
        );
        assert_eq!(
            check_service_type_fully_qualified("_PRINTER._sub._HTTP._TCP.LOCAL."),
            Ok(MdnsLabelType::SubType)
        );
    }

    #[test]
    fn test_normalize_service_type_lowercases() {
        assert_eq!(
            normalize_service_type("_Http._tcp.local."),
            Ok("_http._tcp.local.".to_string())
        );
        assert_eq!(
            normalize_service_type("  _HTTP._TCP.LOCAL.  "),
            Ok("_http._tcp.local.".to_string())
        );
        assert_eq!(
            normalize_service_type("_PRINTER._SUB._HTTP._tcp.local."),
            Ok("_printer._sub._http._tcp.local.".to_string())
        );
    }

    #[test]
    fn test_normalize_service_type_rejects_invalid() {
        assert_eq!(
            normalize_service_type("_http._tcp.local"),
            Err(MdnsError::MissingTrailingDot)
        );
        assert_eq!(
            normalize_service_type("_http._ftp.local."),
            Err(MdnsError::InvalidProtocol)
        );
        assert_eq!(
            normalize_service_type("_http._tcp.example."),
            Err(MdnsError::InvalidDomain)
        );
    }

    #[test]
    fn test_canonicalize_wire_type_lowercases() {
        assert_eq!(
            canonicalize_wire_type("_Http._TCP.local."),
            "_http._tcp.local."
        );
        assert_eq!(
            canonicalize_wire_type("_Printer._SUB._HTTP._tcp.local."),
            "_printer._sub._http._tcp.local."
        );
        assert_eq!(
            canonicalize_wire_type("_http._tcp.local."),
            "_http._tcp.local."
        );
    }

    #[test]
    fn test_valid_subtype_is_accepted() {
        assert_eq!(
            check_service_type_fully_qualified("_printer._sub._http._tcp.local."),
            Ok(MdnsLabelType::SubType)
        );
    }

    #[test]
    fn test_missing_trailing_dot_is_rejected() {
        assert_eq!(
            check_service_type_fully_qualified("_http._tcp.local"),
            Err(MdnsError::MissingTrailingDot)
        );
    }

    #[test]
    fn test_wrong_domain_is_rejected() {
        assert_eq!(
            check_service_type_fully_qualified("_http._tcp.example."),
            Err(MdnsError::InvalidDomain)
        );
    }
}

#[cfg(test)]
mod escaping_tests {
    use super::bytes_option_to_string_option_with_escaping;

    #[test]
    fn test_valid_utf8_passes_through() {
        assert_eq!(
            bytes_option_to_string_option_with_escaping(Some(b"hello".as_slice())),
            Some("hello".to_string())
        );
    }

    #[test]
    fn test_control_characters_are_escaped() {
        assert_eq!(
            bytes_option_to_string_option_with_escaping(Some(b"a\x01b".as_slice())),
            Some("a\\u0001b".to_string())
        );
    }

    #[test]
    fn test_invalid_utf8_is_hexlified() {
        assert_eq!(
            bytes_option_to_string_option_with_escaping(Some([0xff, 0x00].as_slice())),
            Some("ff00".to_string())
        );
    }

    #[test]
    fn test_none_stays_none() {
        assert_eq!(bytes_option_to_string_option_with_escaping(None), None);
    }
}

#[cfg(test)]
mod instance_fullname_tests {
    use super::escape_instance_fullname;

    #[test]
    fn test_escape_passes_through_names_without_service_type() {
        for name in [
            "no-dot",
            "a.b",
            "a._http._tcp.local",
            "a.b._bad._xyz.local.",
        ] {
            assert_eq!(escape_instance_fullname(name), name);
        }
    }
}
#[cfg(test)]
mod daemon_status_tests {
    use super::{
        DaemonStatus, DaemonStatusChangedEvent, EnabledInterface, Membership, RunningState,
        SocketState,
    };
    use serde_json::json;

    #[test]
    fn test_running_status_serializes_tagged_with_snake_case_fields() {
        let event = DaemonStatusChangedEvent {
            status: DaemonStatus::Running(RunningState {
                ipv4_socket: SocketState {
                    bound: true,
                    bind_error: None,
                },
                ipv6_socket: SocketState {
                    bound: false,
                    bind_error: Some("Address family not supported".to_string()),
                },
                enabled_interfaces: vec![EnabledInterface {
                    name: "eth0".to_string(),
                    index: 2,
                    ipv4: Some(Membership {
                        addresses: vec!["192.168.1.10".parse().expect("valid ip")],
                        joined: false,
                        join_error: Some("No such device".to_string()),
                    }),
                    ipv6: None,
                }],
            }),
        };

        assert_eq!(
            serde_json::to_value(&event).expect("serializes"),
            json!({
                "status": {
                    "status": "running",
                    "ipv4_socket": { "bound": true, "bind_error": null },
                    "ipv6_socket": {
                        "bound": false,
                        "bind_error": "Address family not supported"
                    },
                    "enabled_interfaces": [{
                        "name": "eth0",
                        "index": 2,
                        "ipv4": {
                            "addresses": ["192.168.1.10"],
                            "joined": false,
                            "join_error": "No such device"
                        },
                        "ipv6": null
                    }]
                }
            })
        );
    }

    #[test]
    fn test_shutdown_status_serializes_as_tag_only() {
        let event = DaemonStatusChangedEvent {
            status: DaemonStatus::Shutdown,
        };

        assert_eq!(
            serde_json::to_value(&event).expect("serializes"),
            json!({ "status": { "status": "shutdown" } })
        );
    }
}
