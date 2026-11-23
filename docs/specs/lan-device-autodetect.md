# LAN device autodetect

Scope: Windows desktop app and Android native client. No Linux, iOS, macOS.

## Existing state (audit)

- Bind: `config.rs:13` defaults to `0.0.0.0`. `commands.rs:137` builds the shown URL from `detect_local_ip` (UDP connect to 8.8.8.8, first hit wins).
- Access code: optional (`config.rs:12`), checked only on `GET /` and `GET /ws` via `?access_code=` (`web.rs:116-131`).
- Identity: none for the host. Profiles key on adb serial (`profile.rs:137`). LAN clients have no id.
- USB: `transport/watcher.rs` uses `adb track-devices`, event driven, auto `adb reverse` plus launch.
- Android: `NativeStreamActivity.kt:104-113` reuses `last_url` or hands off to `MainActivity`'s manual address dialog.

## Decisions

1. Method: DNS-SD over mDNS, service `_weylus._tcp.local`. Android uses `NsdManager` (no dependency). Confirm the local network permission for the app's target SDK in step 4. A UDP broadcast needs a custom protocol and multicast lock handling on Android for no gain.
2. Windows registration: `DnsServiceRegister` from the `windows` crate already in the build. The Windows DNS Client service owns UDP 5353, so Weylus binds no new socket and triggers no extra firewall prompt. If it proves unreliable, fall back to `mdns-sd` (pure Rust) and record an ADR.
3. Advertiser: the host. The host only registers while the server is running. Android only browses.
4. Ready: server listener is bound to a non-loopback address, the encoder pipeline initialised, and the host unlocked. Register on ready, unregister on stop or on bind failure.
5. TXT fields (no secrets): `v` protocol version, `id` random per-install host id, `name` machine name, `auth` is `0` or `1` (code required), `rdy` is `1`. Port comes from SRV.
6. Pairing: the host generates a random 256-bit pairing key per client. The client receives it only through the desktop QR code or the USB link, and stores it with the host `id`. The client never sends an access code or the pairing key to a discovered host.
7. Spoofing: mDNS has no authentication, so a LAN device can copy any advertised `name` or `id`. Neither field proves identity. Before streaming, client and host complete a mutual nonce challenge (HMAC-SHA256 keyed by the pairing key). A short access code is not the HMAC key because a rogue host can brute-force it offline. An unpaired discovered host shows **Pair with QR** and cannot connect.
8. Firewall: no changes, no elevation. If the first connect to a discovered host times out, the Android UI says the host may be blocking inbound TCP on its Public network profile. The desktop UI shows the active profile type next to the URL.
9. Adapters: the host registers on all up, non-loopback adapters. VPN, Hyper-V, WSL, and virtual display adapters are skipped when `DnsServiceRegister` is given an explicit interface list: use `GetAdaptersAddresses` and keep only adapters with a gateway and `IfType` Ethernet or Wi-Fi. Replace `detect_local_ip` for the shown URL with the same list. Android resolves the service and connects to the resolved address on the Wi-Fi network it was found on.
10. Expiry: Android removes a host on `onServiceLost`, and also when a resolve or connect attempt fails twice. Host list entries older than 30 s without a refresh are greyed out, then dropped at 2 min. The host sends a goodbye on stop.
11. USB coexistence: USB stays the preferred path. The watcher keeps `adb reverse` and loopback URL. When Android sees a discovered host whose `id` matches its current loopback host, it hides the LAN entry. A LAN session never creates an adb profile.
12. Client id: Android generates a random UUID on first run and sends it in an optional `client_id` field of `ClientConfiguration`. The host keys LAN profiles as `lan-<uuid>` through the existing `ProfileStore` sanitiser.

## UI states

- Android: Searching, Found (list: name, paired badge, ready), Pairing (scan QR), Connecting, Connected, Unreachable (firewall hint), No Wi-Fi.
- Desktop: server Stopped (not advertised), Advertising (shows `id` fingerprint and network profile), Advertise failed (shows reason, manual URL still works).

## Test plan

1. Rust unit: TXT builder emits no code and the right `auth` value. Adapter filter keeps Wi-Fi/Ethernet and drops VPN and virtual types.
2. Rust unit: host id persists across restarts.
3. Kotlin unit: host list expiry and USB dedupe by `id`.
4. Manual on one Windows PC and one phone: start server, host appears within 3 s. Stop server, host disappears within 5 s. VPN on, correct adapter advertised. Public profile, connect fails with the hint.
5. Spoof check: second PC advertises the same `name` and `id` without the pairing key. Android fails the challenge, shows a mismatch, and sends no secret.

## Implementation order

1. Host id and `client_id` in config and protocol (`config.rs`, `protocol.rs`, `ts/lib.ts` stays in sync).
2. Adapter selection helper and shown-URL fix in `commands.rs`.
3. `DnsServiceRegister` wrapper in `src/transport/mdns.rs`, wired to server start and stop.
4. Pairing key delivery over QR and USB, mutual challenge on `/ws`, and an ADR for it.
5. Android `NsdManager` browse and resolve, host list UI in `MainActivity`, pairing screen.
6. Keep `?access_code=` for manually entered browser URLs only.
7. Desktop UI states in `App.tsx`. Update `src/transport/CONTEXT.md` and `android/CONTEXT.md`.
