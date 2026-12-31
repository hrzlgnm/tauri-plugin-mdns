// Copyright 2026 hrzlgnm
// SPDX-License-Identifier: MIT

//! mDNS browsing engine: daemon lifecycle, browse tasks, interface
//! management, and event emission.
//!
//! Ported from the `mdns-browser` application backend so both apps share
//! one implementation.

use crate::models::*;
use mdns_sd::{BrowseOptions, Error, IfKind, ServiceDaemon, ServiceEvent};
#[cfg(not(windows))]
use pnet::datalink;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    net::IpAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tauri::{Emitter, Runtime, Window};

type SharedServiceDaemon = Arc<Mutex<ServiceDaemon>>;

const BROWSE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(20);
const BROWSE_RETRY_ATTEMPTS: usize = 100;
const MDNS_SD_META_SERVICE: &str = "_services._dns-sd._udp.local.";
const MDNS_SD_IP_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
const METRICS_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
const INTERFACES_LIST_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
const DAEMON_STATUS_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
const DAEMON_STATUS_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(20);
const DAEMON_STATUS_RETRY_ATTEMPTS: usize = 100;
const VERIFY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Starts browsing with live subtypes enabled, retrying while the
/// daemon's command channel is full.
async fn browse_with_retry(
    daemon: &ServiceDaemon,
    service_type: &str,
) -> Result<mdns_sd::Receiver<ServiceEvent>, Error> {
    let options = BrowseOptions::new().with_live_subtypes(true);
    let mut attempts = 0;
    loop {
        match daemon.browse_with(service_type, options.clone()) {
            Ok(rx) => return Ok(rx),
            Err(Error::Again) if attempts < BROWSE_RETRY_ATTEMPTS => {
                attempts += 1;
                log::warn!(
                    "Failed to start browsing for {service_type}, retrying ({attempts}/{BROWSE_RETRY_ATTEMPTS})"
                );
                tokio::time::sleep(BROWSE_RETRY_DELAY).await;
            }
            Err(e) => {
                log::error!(
                    "Giving up browsing for {service_type} after {attempts} retries: {e:?}"
                );
                return Err(e);
            }
        }
    }
}

pub struct ManagedState {
    daemon: SharedServiceDaemon,
    /// Active instance-browse service types.
    queriers: Arc<Mutex<HashSet<String>>>,
    metrics_subscribed: AtomicBool,
    interfaces_subscribed: AtomicBool,
    daemon_status_subscribed: AtomicBool,
    ipv4_enabled: AtomicBool,
    ipv6_enabled: AtomicBool,
    disabled_interfaces: Arc<Mutex<HashSet<String>>>,
}

impl ManagedState {
    pub fn new() -> Self {
        Self {
            daemon: initialize_shared_daemon(),
            queriers: Arc::new(Mutex::new(HashSet::new())),
            metrics_subscribed: AtomicBool::new(false),
            interfaces_subscribed: AtomicBool::new(false),
            daemon_status_subscribed: AtomicBool::new(false),
            ipv4_enabled: AtomicBool::new(true),
            ipv6_enabled: AtomicBool::new(true),
            disabled_interfaces: Arc::new(Mutex::new(HashSet::new())),
        }
    }
}

impl Default for ManagedState {
    fn default() -> Self {
        Self::new()
    }
}

fn initialize_shared_daemon() -> SharedServiceDaemon {
    let daemon = ServiceDaemon::new().expect("Failed to create daemon");
    if let Err(err) = daemon.set_ip_check_interval(MDNS_SD_IP_CHECK_INTERVAL.as_secs() as u32) {
        log::warn!("Failed to set ip check interval: {err:?}, continuing anyway");
    }
    if let Err(err) = daemon.disable_interface(enumerate_mdns_incapable_interfaces()) {
        log::warn!("Failed to disable interface: {err:?}, continuing anyway");
    }
    Arc::new(Mutex::new(daemon))
}

fn convert_interface_id(id: &mdns_sd::InterfaceId) -> InterfaceScope {
    InterfaceScope {
        name: id.name.clone(),
        index: id.index,
    }
}

fn convert_to_scoped_addr(host_ip: &mdns_sd::ScopedIp) -> ScopedAddr {
    match host_ip {
        mdns_sd::ScopedIp::V4(host_ip_v4) => {
            let interfaces: BTreeSet<InterfaceScope> = host_ip_v4
                .interface_ids()
                .iter()
                .map(convert_interface_id)
                .collect();
            ScopedAddr {
                addr: host_ip.to_ip_addr(),
                interfaces,
                scope_id: None,
            }
        }
        mdns_sd::ScopedIp::V6(host_ip_v6) => {
            let interface = convert_interface_id(host_ip_v6.scope_id());
            let ip_addr = host_ip.to_ip_addr();
            let is_link_local = matches!(ip_addr, IpAddr::V6(v6) if v6.is_unicast_link_local());
            let scope_id = if is_link_local {
                #[cfg(windows)]
                {
                    Some(interface.index.to_string())
                }
                #[cfg(not(windows))]
                {
                    Some(interface.name.clone())
                }
            } else {
                None
            };
            let interfaces = BTreeSet::from([interface]);
            ScopedAddr {
                addr: ip_addr,
                interfaces,
                scope_id,
            }
        }
        _ => unreachable!(),
    }
}

/// Converts a daemon `ResolvedService` into the emitted wire shape.
///
/// Service types and subtypes use lowercase canonical form (see
/// [`canonicalize_wire_type`]); instance fullnames (unescaped, see
/// [`unescape_instance_fullname`]) and hostnames keep wire case for display.
fn from_resolved_service(resolved: &mdns_sd::ResolvedService) -> ResolvedService {
    let addresses: Vec<ScopedAddr> = resolved
        .addresses
        .iter()
        .map(convert_to_scoped_addr)
        .collect();

    let mut consolidated: Vec<ScopedAddr> = Vec::new();
    for addr in addresses {
        let is_ipv6_link_local = matches!(addr.addr, IpAddr::V6(v6) if v6.is_unicast_link_local());
        if is_ipv6_link_local {
            consolidated.push(addr);
        } else if let Some(existing) = consolidated.iter_mut().find(|a| a.addr == addr.addr) {
            existing.interfaces.extend(addr.interfaces);
        } else {
            consolidated.push(addr);
        }
    }
    consolidated.sort();

    let mut sorted_txt: Vec<TxtRecord> = resolved
        .txt_properties
        .iter()
        .map(|r| TxtRecord {
            key: r.key().into(),
            val: bytes_option_to_string_option_with_escaping(r.val()),
        })
        .collect();
    sorted_txt.sort_by(|a, b| a.key.cmp(&b.key));
    ResolvedService {
        instance_fullname: unescape_instance_fullname(&resolved.fullname),
        // Lowercase canonical form: frontends group by this string,
        // so wire case would split results.
        service_type: canonicalize_wire_type(&resolved.ty_domain),
        hostname: resolved.host.clone(),
        port: resolved.port,
        addresses: consolidated,
        subtype: resolved
            .sub_ty_domain
            .as_ref()
            .map(|s| canonicalize_wire_type(s)),
        live_subtypes: resolved
            .live_subtypes
            .iter()
            .map(|s| canonicalize_wire_type(s))
            .collect(),
        txt: sorted_txt,
        updated_at_micros: timestamp_micros(),
        dead: false,
    }
}

/// Builds the `service-removed` payload from the instance fullname that
/// `ServiceEvent::ServiceRemoved` carries.
///
/// The event's service type is ignored: for a subtype browse it is the
/// subtype key, while `service-resolved` names the instance under its
/// main type, which the fullname already ends in.
fn service_removed_event(reported_fullname: &str) -> ServiceRemovedEvent {
    ServiceRemovedEvent {
        instance_name: unescape_instance_fullname(reported_fullname),
        at_micros: timestamp_micros(),
    }
}

/// Emits an event to the window, logging (but not propagating) failures.
fn emit_event<R: Runtime, T>(window: &Window<R>, event: &str, payload: &T)
where
    T: serde::Serialize + std::fmt::Debug,
{
    log::trace!("Emitting event: {event} with payload: {payload:#?}");
    if let Err(e) = window.emit(event, payload) {
        log::error!("Failed to emit {event} event: {e:?}");
    }
}

/// Drops a failed instance browse, so its type stays retryable instead
/// of lingering in the active set forever.
fn reconcile_querier_exit(queriers: &Arc<Mutex<HashSet<String>>>, service_type: &str) {
    match queriers.lock() {
        Ok(mut queriers) => {
            queriers.remove(service_type);
        }
        Err(err) => {
            log::error!("Failed to lock running queriers: {err:?}");
        }
    }
}

/// Starts service-type discovery on the meta service, emitting
/// `service-type-found` for each valid type.
pub fn browse_types<R: Runtime>(window: Window<R>, state: &ManagedState) -> Result<(), String> {
    let daemon = state
        .daemon
        .lock()
        .map_err(|e| format!("Failed to lock daemon: {e:?}"))?;

    daemon
        .stop_browse(MDNS_SD_META_SERVICE)
        .map_err(|e| format!("Failed to stop browsing for {MDNS_SD_META_SERVICE}: {e:?}"))?;

    let daemon = daemon.clone();
    tauri::async_runtime::spawn(async move {
        let receiver = match browse_with_retry(&daemon, MDNS_SD_META_SERVICE).await {
            Ok(receiver) => receiver,
            Err(_) => return,
        };
        while let Ok(event) = receiver.recv_async().await {
            match event {
                ServiceEvent::ServiceFound(_service_type, full_name) => {
                    match check_service_type_fully_qualified(full_name.as_str()) {
                        Ok(MdnsLabelType::ServiceType) => {
                            // Emit the wire case: frontends browse it back
                            // through `browse_many`, and the daemon matches
                            // browse keys exactly, so lowercasing here would
                            // hide canonically mixed-case advertisers (e.g.
                            // nearby-send).
                            let service_type = full_name;
                            emit_event(
                                &window,
                                "service-type-found",
                                &ServiceTypeFoundEvent { service_type },
                            );
                        }
                        Ok(MdnsLabelType::SubType) => {
                            log::debug!(
                                "Ignoring subtype `{full_name}` found during service type browsing"
                            );
                        }
                        Err(e) => {
                            log::debug!("Ignoring invalid service type `{full_name}`: {e}")
                        }
                    }
                }
                ServiceEvent::SearchStopped(service_type)
                    if service_type == MDNS_SD_META_SERVICE =>
                {
                    break;
                }
                _ => {}
            }
        }
    });
    Ok(())
}

/// Stops all running instance browses.
///
/// Service-type discovery keeps running: it is the persistent watch that
/// tells frontends which types to browse.
///
/// Entries whose daemon stop fails are kept and the failure is
/// propagated. (`mdns-sd` only fails the stop itself on a full command
/// channel or a dead daemon, never for an unknown service type.)
pub fn stop_browse(state: &ManagedState) -> Result<(), String> {
    let daemon = state
        .daemon
        .lock()
        .map_err(|e| format!("Failed to lock daemon: {e:?}"))?;
    let mut queriers = state
        .queriers
        .lock()
        .map_err(|e| format!("Failed to lock running queriers: {e:?}"))?;
    let mut failed = Vec::new();
    for ty_domain in queriers.iter() {
        if let Err(e) = daemon.stop_browse(ty_domain) {
            log::error!("Failed to stop browsing for {ty_domain}: {e:?}");
            failed.push(ty_domain.clone());
        }
    }
    if !failed.is_empty() {
        queriers.retain(|ty_domain| failed.contains(ty_domain));
        return Err(format!("Failed to stop browsing for {}", failed.join(", ")));
    }

    queriers.clear();
    Ok(())
}

/// Starts instance browsing for each given service type, emitting
/// `service-resolved` and `service-removed`.
pub fn browse_many<R: Runtime>(
    service_types: Vec<String>,
    window: Window<R>,
    state: &ManagedState,
) {
    let daemon = match state.daemon.lock() {
        Ok(daemon) => daemon.clone(),
        Err(err) => {
            log::error!("Failed to lock daemon: {err:?}");
            return;
        }
    };
    let fresh: Vec<String> = match state.queriers.lock() {
        Ok(mut queriers) => select_fresh_browses(service_types, &mut queriers),
        Err(err) => {
            log::error!("Failed to lock running queriers: {err:?}");
            return;
        }
    };

    for service_type in fresh {
        let daemon = daemon.clone();
        let queriers = state.queriers.clone();
        let window = window.clone();
        tauri::async_runtime::spawn(async move {
            let receiver = match browse_with_retry(&daemon, &service_type).await {
                Ok(receiver) => receiver,
                Err(_) => {
                    reconcile_querier_exit(&queriers, &service_type);
                    return;
                }
            };

            while let Ok(event) = receiver.recv_async().await {
                match event {
                    ServiceEvent::ServiceResolved(resolved) => emit_event(
                        &window,
                        "service-resolved",
                        &ServiceResolvedEvent {
                            service: from_resolved_service(&resolved),
                        },
                    ),

                    ServiceEvent::ServiceRemoved(_service_type, instance_fullname) => {
                        emit_event(
                            &window,
                            "service-removed",
                            &service_removed_event(&instance_fullname),
                        );
                    }
                    ServiceEvent::SearchStopped(_service_type) => {
                        break;
                    }
                    _ => {}
                }
            }
        });
    }
}

/// Normalizes requested service types to lowercase canonical form and
/// returns the keys to start browsing, recording them in `queriers`.
///
/// For each input two keys are browsed at most: the lowercase canonical
/// form (so `_Http._tcp` finds lowercase advertisers) and the as-given
/// wire form when it is itself fully qualified and different (so a
/// canonically mixed-case advertiser like nearby-send is found when the
/// frontend passes the discovered wire name back). The daemon matches
/// browse keys exactly, so either key alone would miss one side.
/// Invalid types are skipped with a warning, as before (the daemon
/// would reject them and `reconcile_querier_exit` drops them).
fn select_fresh_browses(service_types: Vec<String>, queriers: &mut HashSet<String>) -> Vec<String> {
    let mut fresh = Vec::new();
    for service_type in service_types {
        let trimmed = service_type.trim();
        let normalized = match normalize_service_type(trimmed) {
            Ok(normalized) => normalized,
            Err(e) => {
                log::warn!("Ignoring invalid service type `{service_type}`: {e}");
                continue;
            }
        };
        if queriers.insert(normalized.clone()) {
            fresh.push(normalized.clone());
        }
        if trimmed != normalized
            && check_service_type_fully_qualified(trimmed).is_ok()
            && queriers.insert(trimmed.to_string())
        {
            fresh.push(trimmed.to_string());
        }
    }
    fresh
}

/// Verifies that an instance is still present on the network.
///
/// Takes the fullname as emitted in `service-resolved`, which is
/// escaped again (see [`escape_instance_fullname`]) before it reaches the daemon.
pub fn verify(instance_fullname: String, state: &ManagedState) -> Result<(), String> {
    let daemon = state
        .daemon
        .lock()
        .map_err(|e| format!("Failed to lock daemon: {e:?}"))?;
    daemon
        .verify(escape_instance_fullname(&instance_fullname), VERIFY_TIMEOUT)
        .map_err(|e| format!("Failed to verify {instance_fullname}: {e:?}"))?;
    Ok(())
}

#[cfg(not(windows))]
/// Checks whether a network interface is capable of mDNS discovery.
///
/// mDNS capable interfaces must have at least one IP address, must not be loopback or point to
/// point, must be running and support multicast and broadcast. On Android there are some `rmnet`
/// (remote network virtual) interfaces for cellular modems without a broadcast capability like
/// ethernet or wifi interfaces, and sometimes a `dummy0` interface without multicast capability,
/// both of which are therefore considered incapable.
fn is_mdns_capable_pnet(interface: &pnet::datalink::NetworkInterface) -> bool {
    !interface.ips.is_empty()
        && !interface.is_loopback()
        && !interface.is_point_to_point()
        && interface.is_multicast()
        && interface.is_broadcast()
        && interface.is_running()
}

#[cfg(not(windows))]
fn enumerate_mdns_incapable_interfaces() -> Vec<IfKind> {
    let interfaces = datalink::interfaces();
    interfaces
        .iter()
        .filter(|interface| {
            // Skip loopback and point to point outright as those are disabled by default and
            // never part of the mDNS interface selection.
            !interface.is_loopback()
                && !interface.is_point_to_point()
                && !is_mdns_capable_pnet(interface)
        })
        .map(|interface| IfKind::from(interface.name.as_str()))
        .collect()
}

#[cfg(windows)]
fn enumerate_mdns_incapable_interfaces() -> Vec<IfKind> {
    if let Ok(adapters) = ipconfig::get_adapters() {
        adapters
            .iter()
            .filter_map(|adapter| {
                // Skip SoftwareLoopback, Tunnel, and Ppp interfaces as these
                // interface types are disabled by default.
                if matches!(
                    adapter.if_type(),
                    ipconfig::IfType::SoftwareLoopback
                        | ipconfig::IfType::Tunnel
                        | ipconfig::IfType::Ppp
                ) {
                    return None;
                }
                if adapter.ip_addresses().is_empty()
                    || adapter.oper_status() != ipconfig::OperStatus::IfOperStatusUp
                    || !(adapter.if_type() == ipconfig::IfType::EthernetCsmacd
                        || adapter.if_type() == ipconfig::IfType::Ieee80211)
                {
                    Some(IfKind::from(adapter.friendly_name()))
                } else {
                    None
                }
            })
            .collect()
    } else {
        vec![]
    }
}

#[cfg(not(windows))]
pub fn enumerate_mdns_capable_interfaces() -> Vec<NetworkInterface> {
    let mut interfaces: Vec<NetworkInterface> = datalink::interfaces()
        .iter()
        .filter(|interface| {
            // The loopback interface is offered as a selection even though it is not multicast
            // capable, as it allows browsing mDNS services that are only advertised on loopback.
            is_mdns_capable_pnet(interface)
                || (interface.is_loopback() && !interface.ips.is_empty())
        })
        .map(|interface| NetworkInterface {
            name: interface.name.clone(),
            addresses: interface.ips.iter().map(|ip| ip.ip().to_string()).collect(),
            enabled: true,
        })
        .collect();
    interfaces.sort_by(|a, b| a.name.cmp(&b.name));
    interfaces
}

#[cfg(windows)]
pub fn enumerate_mdns_capable_interfaces() -> Vec<NetworkInterface> {
    let adapters = match ipconfig::get_adapters() {
        Ok(adapters) => adapters,
        Err(err) => {
            log::error!("Failed to get network adapters: {err:?}");
            return vec![];
        }
    };
    let mut interfaces: Vec<NetworkInterface> = adapters
        .iter()
        .filter(|adapter| {
            // The loopback adapter is offered as a selection even though it is not
            // multicast capable, as it allows browsing mDNS services that are only
            // advertised on loopback.
            (!adapter.ip_addresses().is_empty()
                && adapter.oper_status() == ipconfig::OperStatus::IfOperStatusUp
                && (adapter.if_type() == ipconfig::IfType::EthernetCsmacd
                    || adapter.if_type() == ipconfig::IfType::Ieee80211))
                || (adapter.if_type() == ipconfig::IfType::SoftwareLoopback
                    && !adapter.ip_addresses().is_empty())
        })
        .map(|adapter| NetworkInterface {
            name: adapter.friendly_name().to_string(),
            addresses: adapter
                .ip_addresses()
                .iter()
                .map(|ip| ip.to_string())
                .collect(),
            enabled: true,
        })
        .collect();
    interfaces.sort_by(|a, b| a.name.cmp(&b.name));
    interfaces
}

async fn poll_interfaces<R: Runtime>(
    window: Window<R>,
    disabled_interfaces: Arc<Mutex<HashSet<String>>>,
) {
    let mut current: Vec<NetworkInterface> = Vec::new();
    loop {
        let disabled = match disabled_interfaces.lock() {
            Ok(disabled) => disabled.clone(),
            Err(err) => {
                log::error!("Failed to lock disabled interfaces: {err:?}");
                return;
            }
        };
        let interfaces =
            set_interface_enabled_flags(enumerate_mdns_capable_interfaces(), &disabled);
        if interfaces != current {
            current = interfaces.clone();
            emit_event(
                &window,
                "interfaces-changed",
                &InterfacesChangedEvent { interfaces },
            );
        }
        tokio::time::sleep(INTERFACES_LIST_CHECK_INTERVAL).await;
    }
}

/// Starts (or refreshes) the periodic `interfaces-changed` emission.
pub fn subscribe_interfaces<R: Runtime>(
    window: Window<R>,
    state: &ManagedState,
) -> Result<(), String> {
    if state
        .interfaces_subscribed
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        tauri::async_runtime::spawn(poll_interfaces(window, state.disabled_interfaces.clone()));
        Ok(())
    } else {
        let disabled = match state.disabled_interfaces.lock() {
            Ok(disabled) => disabled.clone(),
            Err(err) => {
                log::error!("Failed to lock disabled interfaces: {err:?}");
                return Err(format!("Failed to lock disabled interfaces: {err:?}"));
            }
        };
        let interfaces =
            set_interface_enabled_flags(enumerate_mdns_capable_interfaces(), &disabled);
        emit_event(
            &window,
            "interfaces-changed",
            &InterfacesChangedEvent { interfaces },
        );
        Ok(())
    }
}

/// Starts the periodic `metrics-changed` emission (first subscription wins).
pub fn subscribe_metrics<R: Runtime>(window: Window<R>, state: &ManagedState) {
    // Avoid multiple subscriptions when the frontend is reloaded.
    if state
        .metrics_subscribed
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        if let Ok(daemon) = state.daemon.lock() {
            let daemon = daemon.clone();
            let mut old_metrics = HashMap::new();
            tauri::async_runtime::spawn(async move {
                loop {
                    if let Ok(metrics_receiver) = daemon.get_metrics() {
                        if let Ok(metrics) = metrics_receiver.recv_async().await {
                            if old_metrics == metrics {
                                continue;
                            }
                            emit_event(
                                &window,
                                "metrics-changed",
                                &MetricsChangedEvent {
                                    metrics: metrics.clone(),
                                },
                            );
                            old_metrics = metrics;
                        } else {
                            break;
                        }
                    } else {
                        break;
                    }

                    tokio::time::sleep(METRICS_CHECK_INTERVAL).await;
                }
            });
        }
    }
}

/// Converts the daemon's status into the emitted wire shape.
///
/// Returns `None` for a status variant this plugin does not know yet
/// (`mdns_sd::DaemonStatus` is non-exhaustive).
fn from_daemon_status(status: &mdns_sd::DaemonStatus) -> Option<DaemonStatus> {
    fn socket(state: &mdns_sd::SocketState) -> SocketState {
        SocketState {
            bound: state.is_bound(),
            bind_error: state.bind_error().map(str::to_string),
        }
    }
    fn membership(membership: &mdns_sd::Membership) -> Membership {
        Membership {
            addresses: membership.addrs().to_vec(),
            joined: membership.is_joined(),
            join_error: membership.join_error().map(str::to_string),
        }
    }
    match status {
        mdns_sd::DaemonStatus::Running(running) => Some(DaemonStatus::Running(RunningState {
            ipv4_socket: socket(running.ipv4_socket()),
            ipv6_socket: socket(running.ipv6_socket()),
            enabled_interfaces: running
                .enabled_intfs()
                .iter()
                .map(|intf| EnabledInterface {
                    name: intf.name().to_string(),
                    index: intf.index(),
                    ipv4: intf.ipv4().map(membership),
                    ipv6: intf.ipv6().map(membership),
                })
                .collect(),
        })),
        mdns_sd::DaemonStatus::Shutdown => Some(DaemonStatus::Shutdown),
        other => {
            log::debug!("Ignoring unknown daemon status: {other:?}");
            None
        }
    }
}

/// The outcome of asking the daemon for its status.
#[derive(Debug, PartialEq)]
enum StatusQuery {
    Known(DaemonStatus),
    /// A status variant this plugin does not know yet; nothing to emit.
    Unknown,
    /// The daemon's command queue was full; asking again may succeed.
    Busy,
}

/// Formats a failed status query for logs and command errors.
fn status_query_error(reason: &str) -> String {
    format!("Failed to query daemon status: {reason}")
}

/// Requests the daemon's current status.
async fn query_daemon_status(daemon: &ServiceDaemon) -> Result<StatusQuery, String> {
    match daemon.status() {
        Ok(receiver) => match receiver.recv_async().await {
            Ok(status) => {
                Ok(from_daemon_status(&status).map_or(StatusQuery::Unknown, StatusQuery::Known))
            }
            Err(_) => Ok(StatusQuery::Known(DaemonStatus::Shutdown)),
        },
        Err(Error::Again) => Ok(StatusQuery::Busy),
        Err(Error::DaemonShutdown) => Ok(StatusQuery::Known(DaemonStatus::Shutdown)),
        Err(e) => Err(status_query_error(&format!("{e:?}"))),
    }
}

/// Polls the daemon's status, emitting `daemon-status-changed` on every
/// change, until the daemon shuts down.
///
/// Failures are logged only when they differ from the previous one, as
/// a lasting condition would otherwise log every interval.
async fn poll_daemon_status<R: Runtime>(window: Window<R>, daemon: ServiceDaemon) {
    let mut current: Option<DaemonStatus> = None;
    let mut last_error: Option<String> = None;
    loop {
        match query_daemon_status(&daemon).await {
            Ok(StatusQuery::Known(status)) => {
                last_error = None;
                let is_shutdown = status == DaemonStatus::Shutdown;
                if current.as_ref() != Some(&status) {
                    emit_event(
                        &window,
                        "daemon-status-changed",
                        &DaemonStatusChangedEvent {
                            status: status.clone(),
                        },
                    );
                    current = Some(status);
                }
                if is_shutdown {
                    break;
                }
            }
            Ok(StatusQuery::Unknown | StatusQuery::Busy) => {}
            Err(e) => {
                if last_error.as_ref() != Some(&e) {
                    log::warn!("{e}");
                }
                last_error = Some(e);
            }
        }
        tokio::time::sleep(DAEMON_STATUS_CHECK_INTERVAL).await;
    }
}

/// Starts the periodic `daemon-status-changed` emission; later calls
/// emit the current status once, so a reloaded frontend gets it at once.
pub async fn subscribe_daemon_status<R: Runtime>(
    window: Window<R>,
    state: &ManagedState,
) -> Result<(), String> {
    let daemon = state
        .daemon
        .lock()
        .map_err(|e| format!("Failed to lock daemon: {e:?}"))?
        .clone();
    if state
        .daemon_status_subscribed
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        tauri::async_runtime::spawn(poll_daemon_status(window, daemon));
        return Ok(());
    }
    for _ in 0..DAEMON_STATUS_RETRY_ATTEMPTS {
        match query_daemon_status(&daemon).await? {
            StatusQuery::Known(status) => {
                emit_event(
                    &window,
                    "daemon-status-changed",
                    &DaemonStatusChangedEvent { status },
                );
                return Ok(());
            }
            StatusQuery::Unknown => return Ok(()),
            StatusQuery::Busy => tokio::time::sleep(DAEMON_STATUS_RETRY_DELAY).await,
        }
    }
    Err(status_query_error("command queue stayed full"))
}

pub fn get_protocol_flags(state: &ManagedState) -> ProtocolFlags {
    let ipv4_enabled = state.ipv4_enabled.load(Ordering::SeqCst);
    let ipv6_enabled = state.ipv6_enabled.load(Ordering::SeqCst);
    ProtocolFlags {
        ipv4: ipv4_enabled,
        ipv6: ipv6_enabled,
    }
}

/// Applies the configured interface selections to the mDNS daemon.
///
/// The daemon applies selections in order with later selections taking precedence, so we first
/// disable all interfaces, then re-enable the IPv4/IPv6 families based on the protocol flags,
/// then disable the interfaces the user has unselected, and finally re-disable the interfaces
/// that are not capable of mDNS.
fn apply_interface_selections(
    daemon: &std::sync::MutexGuard<ServiceDaemon>,
    disabled_interfaces: &HashSet<String>,
    ipv4_enabled: bool,
    ipv6_enabled: bool,
) -> Result<(), String> {
    daemon
        .disable_interface(IfKind::All)
        .map_err(|e| format!("Failed to disable all interfaces: {e:?}"))?;
    if ipv4_enabled {
        daemon
            .enable_interface(IfKind::IPv4)
            .map_err(|e| format!("Failed to enable IPv4 interfaces: {e:?}"))?;
    }
    if ipv6_enabled {
        daemon
            .enable_interface(IfKind::IPv6)
            .map_err(|e| format!("Failed to enable IPv6 interfaces: {e:?}"))?;
    }
    for name in disabled_interfaces {
        daemon
            .disable_interface(IfKind::Name(name.clone()))
            .map_err(|e| format!("Failed to disable {name} interface: {e:?}"))?;
    }
    // We have to disable interfaces that are not capable of mDNS, as enabling IPv4 or IPv6 may
    // also enable those interfaces.
    if let Err(err) = daemon.disable_interface(enumerate_mdns_incapable_interfaces()) {
        // Log the error but continue, as this is not critical.
        log::warn!("Failed to disable interfaces: {err:?}, continuing anyway");
    }
    Ok(())
}

/// Marks the given interfaces as enabled based on the provided set of disabled interface names.
fn set_interface_enabled_flags(
    mut interfaces: Vec<NetworkInterface>,
    disabled: &HashSet<String>,
) -> Vec<NetworkInterface> {
    for interface in &mut interfaces {
        interface.enabled = !disabled.contains(&interface.name);
    }
    interfaces
}

pub fn set_protocol_flags(state: &ManagedState, flags: ProtocolFlags) -> Result<(), String> {
    let disabled_interfaces = state
        .disabled_interfaces
        .lock()
        .map_err(|e| format!("Failed to lock disabled interfaces: {e:?}"))?
        .clone();
    let daemon = state
        .daemon
        .lock()
        .map_err(|e| format!("Failed to lock daemon: {e:?}"))?;
    if let Err(err) =
        apply_interface_selections(&daemon, &disabled_interfaces, flags.ipv4, flags.ipv6)
    {
        log::error!("Failed to apply interface selections: {err}");
        return Err(err);
    }
    state.ipv4_enabled.store(flags.ipv4, Ordering::SeqCst);
    state.ipv6_enabled.store(flags.ipv6, Ordering::SeqCst);
    Ok(())
}

pub fn set_interfaces(state: &ManagedState, enabled: Vec<String>) -> Result<(), String> {
    let enabled: HashSet<String> = enabled.into_iter().collect();
    let capable_names: HashSet<String> = enumerate_mdns_capable_interfaces()
        .into_iter()
        .map(|interface| interface.name)
        .collect();
    let new_disabled = capable_names
        .difference(&enabled)
        .cloned()
        .collect::<HashSet<_>>();

    let mut disabled_interfaces = state
        .disabled_interfaces
        .lock()
        .map_err(|e| format!("Failed to lock disabled interfaces: {e:?}"))?;
    if *disabled_interfaces == new_disabled {
        return Ok(());
    }

    let daemon = state
        .daemon
        .lock()
        .map_err(|e| format!("Failed to lock daemon: {e:?}"))?;
    let ipv4_enabled = state.ipv4_enabled.load(Ordering::SeqCst);
    let ipv6_enabled = state.ipv6_enabled.load(Ordering::SeqCst);
    if let Err(err) = apply_interface_selections(&daemon, &new_disabled, ipv4_enabled, ipv6_enabled)
    {
        log::error!("Failed to apply interface selections: {err}");
        return Err(err);
    }
    *disabled_interfaces = new_disabled;
    Ok(())
}

#[cfg(test)]
mod browse_selection_tests {
    use super::select_fresh_browses;
    use std::collections::HashSet;

    #[test]
    fn test_case_variants_browse_wire_and_canonical() {
        let mut queriers = HashSet::new();
        let fresh = select_fresh_browses(
            vec![
                "_Http._tcp.local.".to_string(),
                "_http._tcp.local.".to_string(),
                "_HTTP._TCP.LOCAL.".to_string(),
            ],
            &mut queriers,
        );
        // Canonical keys first, then each distinct wire form.
        assert_eq!(
            fresh,
            vec![
                "_http._tcp.local.".to_string(),
                "_Http._tcp.local.".to_string(),
                "_HTTP._TCP.LOCAL.".to_string(),
            ]
        );
        assert_eq!(queriers.len(), 3);
    }

    #[test]
    fn test_mixed_case_advertiser_browses_wire_form() {
        // nearby-send advertises uppercase canonically; only the exact
        // wire key discovers it, while the canonical key covers the
        // lowercase guess.
        let mut queriers = HashSet::new();
        let fresh =
            select_fresh_browses(vec!["_FC9F5ED42C8A._tcp.local.".to_string()], &mut queriers);
        assert_eq!(
            fresh,
            vec![
                "_fc9f5ed42c8a._tcp.local.".to_string(),
                "_FC9F5ED42C8A._tcp.local.".to_string(),
            ]
        );
        assert_eq!(queriers.len(), 2);
    }

    #[test]
    fn test_invalid_types_leave_no_active_entry() {
        let mut queriers = HashSet::new();
        let fresh = select_fresh_browses(
            vec![
                "_http._ftp.local.".to_string(),
                "not-a-type".to_string(),
                String::new(),
            ],
            &mut queriers,
        );
        assert!(fresh.is_empty());
        assert!(queriers.is_empty());
    }

    #[test]
    fn test_already_browsed_types_are_skipped() {
        let mut queriers = HashSet::from(["_http._tcp.local.".to_string()]);
        // Canonical key already active; only the new wire form starts.
        let fresh = select_fresh_browses(vec!["_HTTP._tcp.local.".to_string()], &mut queriers);
        assert_eq!(fresh, vec!["_HTTP._tcp.local.".to_string()]);
        assert_eq!(queriers.len(), 2);
    }

    #[test]
    fn test_distinct_types_all_start() {
        let mut queriers = HashSet::new();
        let fresh = select_fresh_browses(
            vec![
                "_http._tcp.local.".to_string(),
                "_ssh._tcp.local.".to_string(),
            ],
            &mut queriers,
        );
        assert_eq!(fresh.len(), 2);
        assert_eq!(queriers.len(), 2);
    }
}

#[cfg(test)]
mod interface_selection_tests {
    use super::{set_interface_enabled_flags, NetworkInterface};
    use std::collections::HashSet;

    fn sample_interfaces() -> Vec<NetworkInterface> {
        vec![
            NetworkInterface {
                name: "en0".to_string(),
                addresses: vec!["192.168.1.1".to_string()],
                enabled: true,
            },
            NetworkInterface {
                name: "en1".to_string(),
                addresses: vec![],
                enabled: true,
            },
        ]
    }

    #[test]
    fn test_set_interface_enabled_flags_keeps_all_enabled_when_nothing_disabled() {
        let result = set_interface_enabled_flags(sample_interfaces(), &HashSet::new());
        assert!(result.iter().all(|interface| interface.enabled));
    }

    #[test]
    fn test_set_interface_enabled_flags_disables_matching_interfaces() {
        let disabled = HashSet::from(["en0".to_string()]);
        let result = set_interface_enabled_flags(sample_interfaces(), &disabled);
        assert!(
            !result
                .iter()
                .find(|interface| interface.name == "en0")
                .expect("To contain en0")
                .enabled
        );
        assert!(
            result
                .iter()
                .find(|interface| interface.name == "en1")
                .expect("To contain en1")
                .enabled
        );
    }
}

#[cfg(all(test, not(windows)))]
mod capable_interface_tests {
    use super::{enumerate_mdns_capable_interfaces, enumerate_mdns_incapable_interfaces};
    use mdns_sd::IfKind;
    use pnet::datalink;

    #[test]
    fn test_loopback_not_included_in_mdns_incapable_interfaces() {
        let result = enumerate_mdns_incapable_interfaces();
        // Gather actual loopback interface names on this system.
        let loopback_names: std::collections::HashSet<String> = {
            datalink::interfaces()
                .into_iter()
                .filter(|iface| iface.is_loopback())
                .map(|iface| iface.name)
                .collect()
        };
        assert!(
            !loopback_names.is_empty(),
            "No loopback interfaces detected on this host; test cannot validate exclusion"
        );
        let any_loopback_found = result.iter().any(|ifkind| match ifkind {
            IfKind::Name(name) => loopback_names.contains(name),
            _ => false,
        });
        assert!(
            !any_loopback_found,
            "Loopback interfaces {:?} should not be included in mdns-incapable interfaces",
            loopback_names
        );
    }

    #[test]
    fn test_loopback_included_in_mdns_capable_interfaces() {
        let result = enumerate_mdns_capable_interfaces();
        // Gather actual loopback interface names on this system.
        let loopback_names: std::collections::HashSet<String> = {
            datalink::interfaces()
                .into_iter()
                .filter(|iface| iface.is_loopback() && !iface.ips.is_empty())
                .map(|iface| iface.name)
                .collect()
        };
        assert!(
            !loopback_names.is_empty(),
            "No loopback interfaces detected on this host; test cannot validate inclusion"
        );
        let any_loopback_found = result
            .iter()
            .any(|interface| loopback_names.contains(&interface.name));
        assert!(
            any_loopback_found,
            "Loopback interfaces {:?} should be included in mdns-capable interfaces",
            loopback_names
        );
    }
}

#[cfg(test)]
mod fullname_tests {
    use super::{from_resolved_service, service_removed_event};
    use crate::models::escape_instance_fullname;

    fn resolve(ty_domain: &str, instance: &str) -> mdns_sd::ResolvedService {
        mdns_sd::ServiceInfo::new(
            ty_domain,
            instance,
            "host.local.",
            "192.168.1.1",
            80,
            None::<std::collections::HashMap<String, String>>,
        )
        .expect("valid service info")
        .as_resolved_service()
    }

    /// Asserts the emitted fullname, that the removal of the same
    /// instance emits the same string, and that `verify` hands the
    /// daemon its own fullname back.
    fn assert_fullname(ty_domain: &str, instance: &str, expected: &str) {
        let resolved = resolve(ty_domain, instance);
        let emitted = from_resolved_service(&resolved).instance_fullname;
        assert_eq!(emitted, expected);
        assert_eq!(
            service_removed_event(&resolved.fullname).instance_name,
            expected
        );
        assert_eq!(escape_instance_fullname(&emitted), resolved.fullname);
    }

    #[test]
    fn test_plain_instance_name_is_unchanged() {
        assert_fullname(
            "_http._tcp.local.",
            "my-service",
            "my-service._http._tcp.local.",
        );
    }

    #[test]
    fn test_instance_dots_are_unescaped() {
        assert_fullname(
            "_lara._tcp.local.",
            "L.A.R.A Hub",
            "L.A.R.A Hub._lara._tcp.local.",
        );
    }

    #[test]
    fn test_instance_trailing_dot_is_kept() {
        assert_fullname("_http._tcp.local.", "ends.", "ends.._http._tcp.local.");
    }

    #[test]
    fn test_instance_internal_and_trailing_dots_are_kept() {
        assert_fullname(
            "_http._tcp.local.",
            "foo.bar.",
            "foo.bar.._http._tcp.local.",
        );
    }

    #[test]
    fn test_instance_backslash_is_unescaped() {
        assert_fullname(
            "_http._tcp.local.",
            r"back\slash",
            r"back\slash._http._tcp.local.",
        );
    }

    #[test]
    fn test_service_type_keeps_wire_case() {
        assert_fullname(
            "_Nearby._tcp.local.",
            "My.Phone",
            "My.Phone._Nearby._tcp.local.",
        );
    }

    #[test]
    fn test_subtype_instance_is_named_under_main_type() {
        assert_fullname(
            "_printer._sub._http._tcp.local.",
            "Office.Printer",
            "Office.Printer._http._tcp.local.",
        );
    }
}

#[cfg(test)]
mod live_subtypes_tests {
    use super::from_resolved_service;

    #[test]
    fn test_live_subtypes_are_lowercased_and_sorted() {
        let mut resolved = mdns_sd::ServiceInfo::new(
            "_http._tcp.local.",
            "Office",
            "host.local.",
            "192.168.1.1",
            80,
            None::<std::collections::HashMap<String, String>>,
        )
        .expect("valid service info")
        .as_resolved_service();
        resolved.live_subtypes = [
            "_Scanner._sub._http._tcp.local.".to_string(),
            "_printer._sub._http._tcp.local.".to_string(),
        ]
        .into();

        let service = from_resolved_service(&resolved);

        assert_eq!(service.subtype, None);
        assert_eq!(
            service.live_subtypes.into_iter().collect::<Vec<_>>(),
            [
                "_printer._sub._http._tcp.local.",
                "_scanner._sub._http._tcp.local.",
            ]
        );
    }
}

#[cfg(test)]
mod daemon_status_tests {
    use super::{from_daemon_status, query_daemon_status, StatusQuery};
    use crate::models::DaemonStatus;
    use mdns_sd::ServiceDaemon;

    #[test]
    fn test_running_daemon_reports_its_sockets_and_interfaces() {
        let daemon = ServiceDaemon::new().expect("daemon starts");
        let status = daemon
            .status()
            .expect("status request")
            .recv()
            .expect("status reply");

        let Some(DaemonStatus::Running(running)) = from_daemon_status(&status) else {
            panic!("expected a running status, got {status:?}");
        };
        assert!(running.ipv4_socket.bound || running.ipv6_socket.bound);
        for socket in [&running.ipv4_socket, &running.ipv6_socket] {
            assert_eq!(socket.bound, socket.bind_error.is_none());
        }
        for intf in &running.enabled_interfaces {
            assert!(intf.ipv4.is_some() || intf.ipv6.is_some());
            for membership in intf.ipv4.iter().chain(intf.ipv6.iter()) {
                assert_eq!(membership.joined, membership.join_error.is_none());
            }
        }

        daemon.shutdown().expect("shutdown request");
    }

    #[test]
    fn test_shut_down_daemon_reports_shutdown() {
        let daemon = ServiceDaemon::new().expect("daemon starts");
        let status = daemon
            .shutdown()
            .expect("shutdown request")
            .recv()
            .expect("shutdown reply");

        assert_eq!(from_daemon_status(&status), Some(DaemonStatus::Shutdown));
    }

    #[test]
    fn test_status_query_after_shutdown_reports_shutdown() {
        let daemon = ServiceDaemon::new().expect("daemon starts");
        daemon
            .shutdown()
            .expect("shutdown request")
            .recv()
            .expect("shutdown reply");

        let status = tauri::async_runtime::block_on(query_daemon_status(&daemon));
        assert_eq!(status, Ok(StatusQuery::Known(DaemonStatus::Shutdown)));
    }
}
