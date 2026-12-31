// Copyright 2026 hrzlgnm
// SPDX-License-Identifier: MIT

import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

/**
 * Fully-qualified service-type names (e.g. `_http._tcp.local.`),
 * mirroring the plugin's `ServiceTypes` Rust alias.
 */
export type ServiceTypes = Array<string>;

/** A discovered TXT record: `key` alone, or `key=value`. */
export interface TxtRecord {
    key: string;
    val: string | null;
}

/** A network interface a resolved address was seen on. */
export interface InterfaceScope {
    name: string;
    index: number;
}

/** A resolved address with the interfaces it was seen on. */
export interface ScopedAddr {
    addr: string;
    interfaces: Array<InterfaceScope>;
    scope_id?: string | null;
}

/** A fully resolved service instance. */
export interface ResolvedService {
    /**
     * Readable instance fullname: the instance name without DNS escapes,
     * a `.`, and the service type as advertised, in wire case (e.g.
     * `L.A.R.A Hub._lara._tcp.local.`), unlike the lowercased
     * {@link ResolvedService.service_type}.
     * Matches `instance_name` of `service-removed` for the same instance
     * and is the form {@link verifyInstance} expects. The instance name
     * may itself contain dots, so don't split it at the first one.
     */
    instance_fullname: string;
    service_type: string;
    hostname: string;
    port: number;
    addresses: Array<ScopedAddr>;
    /**
     * The browsed subtype, or `null` when the primary service type was
     * browsed, even if the instance has subtypes (see
     * {@link ResolvedService.live_subtypes}).
     */
    subtype: string | null;
    /**
     * All subtypes of the instance received so far (e.g.
     * `_printer._sub._http._tcp.local.`), lowercased and sorted. Another
     * `service-resolved` follows when a subtype is added or removed.
     */
    live_subtypes: Array<string>;
    txt: Array<TxtRecord>;
    /** Microseconds since the Unix epoch, as a string. */
    updated_at_micros: string;
    dead: boolean;
}

/** A network interface selectable for mDNS browsing. */
export interface NetworkInterface {
    name: string;
    addresses: Array<string>;
    enabled: boolean;
}

/** Enabled IP protocol families. */
export interface ProtocolFlags {
    ipv4: boolean;
    ipv6: boolean;
}

/** Payload of the `service-type-found` event. */
export interface ServiceTypeFoundEvent {
    service_type: string;
}

/** Payload of the `service-resolved` event. */
export interface ServiceResolvedEvent {
    service: ResolvedService;
}

/** Payload of the `service-removed` event. */
export interface ServiceRemovedEvent {
    /**
     * The removed instance's readable fullname, in the same form as
     * {@link ResolvedService.instance_fullname}, not the bare instance name.
     */
    instance_name: string;
    /** Microseconds since the Unix epoch, as a string. */
    at_micros: string;
}

/** Payload of the `interfaces-changed` event. */
export interface InterfacesChangedEvent {
    interfaces: Array<NetworkInterface>;
}

/** Payload of the `metrics-changed` event. */
export interface MetricsChangedEvent {
    metrics: Record<string, number>;
}

/** The state of the daemon's multicast socket of one IP version. */
export interface SocketState {
    bound: boolean;
    bind_error: string | null;
}

/** The multicast group membership of one IP version on an interface. */
export interface Membership {
    /** Sorted by numeric value. */
    addresses: Array<string>;
    joined: boolean;
    /** The error from the last failed join; the daemon retries at its next IP check. */
    join_error: string | null;
}

/** A network interface enabled in the daemon. */
export interface EnabledInterface {
    name: string;
    index: number;
    /** `null` when the daemon has no IPv4 address on the interface. */
    ipv4: Membership | null;
    /** `null` when the daemon has no IPv6 address on the interface. */
    ipv6: Membership | null;
}

/**
 * The mDNS daemon's status: `running` with its local setup, or
 * `shutdown` once discovery is no longer possible.
 */
export type DaemonStatus =
    | {
          status: 'running';
          ipv4_socket: SocketState;
          ipv6_socket: SocketState;
          /** Ordered by interface index. */
          enabled_interfaces: Array<EnabledInterface>;
      }
    | { status: 'shutdown' };

/** Payload of the `daemon-status-changed` event. */
export interface DaemonStatusChangedEvent {
    status: DaemonStatus;
}

/**
 * Native `localNetwork` permission state, as reported by
 * {@link localNetworkStatus} and {@link requestLocalNetworkAccess}.
 * Always `granted` off Android; on Android 17+ (targeting SDK 37) one of
 * the four states.
 */
export type LocalNetworkState = 'granted' | 'denied' | 'prompt' | 'prompt-with-rationale';

/**
 * Starts service-type discovery, emitting `service-type-found` events.
 *
 * Refuses while local-network access is not granted (Android 17+
 * targeting SDK 37): check {@link localNetworkStatus} first and drive
 * the consent flow through {@link requestLocalNetworkAccess}.
 */
export async function browseTypes(): Promise<void> {
    return invoke('plugin:mdns|browse_types');
}

/**
 * Starts instance browsing for each given service type, emitting
 * `service-resolved` and `service-removed` events.
 *
 * Refuses while local-network access is not granted (Android 17+
 * targeting SDK 37): check {@link localNetworkStatus} first and drive
 * the consent flow through {@link requestLocalNetworkAccess}.
 */
export async function browseMany(serviceTypes: Array<string>): Promise<void> {
    return invoke('plugin:mdns|browse_many', { serviceTypes });
}

/** Stops all running instance browses. */
export async function stopBrowse(): Promise<void> {
    return invoke('plugin:mdns|stop_browse');
}

/**
 * Verifies that an instance is still present on the network.
 *
 * Pass {@link ResolvedService.instance_fullname} as received; the plugin
 * escapes it for the daemon. An already escaped name (`L\.A...`) would be
 * escaped twice and match nothing, still resolving without an error.
 */
export async function verifyInstance(instanceFullname: string): Promise<void> {
    return invoke('plugin:mdns|verify', { instanceFullname });
}

/** Starts (or refreshes) the periodic `interfaces-changed` emission. */
export async function subscribeInterfaces(): Promise<void> {
    return invoke('plugin:mdns|subscribe_interfaces');
}

/** Starts the periodic `metrics-changed` emission (first call wins). */
export async function subscribeMetrics(): Promise<void> {
    return invoke('plugin:mdns|subscribe_metrics');
}

/**
 * Starts the periodic `daemon-status-changed` emission, sent whenever the
 * daemon's status changes. Later calls (e.g. after a frontend reload)
 * re-emit the current status, and reject if it cannot be read. A status
 * the plugin does not know yet is not emitted.
 */
export async function subscribeDaemonStatus(): Promise<void> {
    return invoke('plugin:mdns|subscribe_daemon_status');
}

/** Reports the enabled IP protocol families. */
export async function getProtocolFlags(): Promise<ProtocolFlags> {
    return invoke('plugin:mdns|get_protocol_flags');
}

/** Applies the enabled IP protocol families. */
export async function setProtocolFlags(flags: ProtocolFlags): Promise<void> {
    return invoke('plugin:mdns|set_protocol_flags', { flags });
}

/** Applies the enabled network interfaces by name. */
export async function setInterfaces(enabled: Array<string>): Promise<void> {
    return invoke('plugin:mdns|set_interfaces', { enabled });
}

/**
 * Reports the native `localNetwork` permission state.
 * Call before browsing; gate discovery on a blocking denied state.
 */
export async function localNetworkStatus(): Promise<LocalNetworkState> {
    return invoke('plugin:mdns|local_network_status');
}

/**
 * Requests the native `localNetwork` permission and reports the
 * resulting state. Call from a user gesture after showing a
 * rationale for the non-granted states of {@link localNetworkStatus}.
 */
export async function requestLocalNetworkAccess(): Promise<LocalNetworkState> {
    return invoke('plugin:mdns|request_local_network_access');
}

/** Listens for discovered service types (after {@link browseTypes}). */
export function onServiceTypeFound(
    cb: (payload: ServiceTypeFoundEvent) => void
): Promise<UnlistenFn> {
    return listen<ServiceTypeFoundEvent>('service-type-found', (event) => cb(event.payload));
}

/** Listens for resolved service instances (after {@link browseMany}). */
export function onServiceResolved(
    cb: (payload: ServiceResolvedEvent) => void
): Promise<UnlistenFn> {
    return listen<ServiceResolvedEvent>('service-resolved', (event) => cb(event.payload));
}

/** Listens for removed service instances (after {@link browseMany}). */
export function onServiceRemoved(
    cb: (payload: ServiceRemovedEvent) => void
): Promise<UnlistenFn> {
    return listen<ServiceRemovedEvent>('service-removed', (event) => cb(event.payload));
}

/** Listens for interface changes (after {@link subscribeInterfaces}). */
export function onInterfacesChanged(
    cb: (payload: InterfacesChangedEvent) => void
): Promise<UnlistenFn> {
    return listen<InterfacesChangedEvent>('interfaces-changed', (event) => cb(event.payload));
}

/** Listens for daemon metric changes (after {@link subscribeMetrics}). */
export function onMetricsChanged(
    cb: (payload: MetricsChangedEvent) => void
): Promise<UnlistenFn> {
    return listen<MetricsChangedEvent>('metrics-changed', (event) => cb(event.payload));
}

/** Listens for daemon status changes (after {@link subscribeDaemonStatus}). */
export function onDaemonStatusChanged(
    cb: (payload: DaemonStatusChangedEvent) => void
): Promise<UnlistenFn> {
    return listen<DaemonStatusChangedEvent>('daemon-status-changed', (event) => cb(event.payload));
}
