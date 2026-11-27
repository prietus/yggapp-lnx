# YggApp for Linux

A Linux desktop client for the [Yggdrasil Network](https://yggdrasil-network.github.io/): an end-to-end encrypted
IPv6 overlay mesh. It is the Linux port of [YggApp for iOS and macOS](https://github.com/prietus/yggapp), with
the same features as the macOS version. Your machine gets
its own `200::/7` address and can reach any Yggdrasil node or service directly, alongside your normal internet.

> **Status: alpha.** Tested on Arch Linux (aarch64) with systemd-resolved and a wlroots compositor.

## Features

- **Tunnel**: Yggdrasil 0.5.x runs in a small system service (`yggappd`), which creates the `ygg0` TUN device.
  It uses the same Go core (`yggkit`) as the Apple apps.
- **Tray icon**: connect, connect automatically, your address and live peers, like the macOS menu bar panel.
  It needs a StatusNotifierItem host (KDE, waybar, most panels; GNOME with the AppIndicator extension).
  Without one, YggApp is a normal window.
- **Full window**: peers with live latency and traffic, the public peer picker and the `.ygg` name table.
- **Sites**: a few Yggdrasil sites (speed test, IP and port checker, directory, search, forum, map) with a live
  connect time, to check that the network is reachable. They open in your browser, also from the tray menu.
- **Public peer picker**: online peers from [publicpeers.neilalexander.dev](https://publicpeers.neilalexander.dev/),
  listed by country. Latency is measured from your machine and peers are sorted by it. "Add Fastest" adds the two
  fastest peers.
- **`.ygg` and other ALFIS names**: a resolver inside the tunnel answers names from the
  [Yggdrasil Web directory](http://[21e:a51c:885b:7db0:166e:927:98cd:d186]/) (refreshed every 24 h while the app
  runs) and forwards every other name, over Yggdrasil, to the [ALFIS resolvers run by Revertron](https://dns.r3v.dev).
  Split DNS through systemd-resolved sends only ALFIS zones
  (`.ygg .anon .btn .conf .index .merch .mirror .mob .screen .srv`) there, so any browser opens `http://forum.ygg/`.
- **Auto-connect**: the service brings the tunnel back at boot, and redials peers right away when the network
  changes or the machine wakes. A manual disconnect stays off.

## How it works

```
┌──────── yggapp (Rust, GTK 4 + libadwaita) ────────┐        ┌──────── yggappd (Go, root) ─────────┐
│ Tray icon · window · peer picker · directory sync │ Unix   │ yggkit                              │
│                                                   │◄──────►│   ├─ yggdrasil-go core              │
└───────────────────────────────────────────────────┘ socket │   ├─ ygg0 TUN  ⇄ Yggdrasil          │
                                                             │   └─ DNS on <subnet>::53            │
                                                             │ systemd-resolved split DNS          │
                                                             │ netlink + logind: redial on change  │
                                                             └─────────────────────────────────────┘
```

| macOS | Linux |
|---|---|
| Packet tunnel system extension | `yggappd.service` (CAP_NET_ADMIN only, sandboxed by systemd) |
| Menu bar panel | Tray icon and its menu |
| "Allow the extension" prompt | "Start Service" banner (`systemctl enable --now yggappd`) |
| VPN profile + `sendProviderMessage` | `/run/yggapp/yggappd.sock`, one JSON line each way |
| On Demand rules | Service starts at boot and reconnects unless you disconnected |
| `NEDNSSettings.matchDomains` | systemd-resolved per-link routing domains |
| Node key in the extension's container | `/var/lib/yggapp/node-config.json`, root only |

Peers, names and settings live in the service (`/var/lib/yggapp/state.json`), so a tunnel started at boot has them
without the app running.

## Installing

**Arch Linux** (builds the latest commit):

```sh
git clone https://github.com/prietus/yggapp-lnx.git
cd yggapp-lnx/packaging/arch
makepkg -si
sudo systemctl enable --now yggappd
yggapp
```

**Anywhere else**, from source. Requirements: Go, Rust (cargo), GTK 4 (≥ 4.12), libadwaita (≥ 1.5) and systemd
with systemd-resolved.

```sh
git clone https://github.com/prietus/yggapp-lnx.git
cd yggapp-lnx
make                      # build/yggappd and target/release/yggapp
sudo make install
sudo systemctl enable --now yggappd
yggapp
```

The control socket is usable by root and one group: the first that exists of `yggapp`, `wheel`, `sudo`
(or `yggappd -group NAME`). Your user has to be in it.

Then open **Browse public peers** and use **Add Fastest**.

To start in the tray at login, run `yggapp --background` from your session's autostart.

## Command line

```sh
yggappd ctl status|up|down|retry|add URI|rm URI|auto on|off   # talks to the service
gapplication action com.prietus.yggapp connect                # drives the running app
```

App actions: `connect`, `disconnect`, `retry-peers`, `public-peers`, `update-names`, `test-dns`.

## Testing

```sh
make test
```

This runs the Go tests (with `-race`) and the app's unit tests: directory parsing, DNS wire format, the public
peer list and the service protocol.

## Differences from the macOS app

- Without systemd-resolved the tunnel still works by address, but names aren't routed to the resolver; the DNS
  section says so.
- No LAN peer discovery (multicast), as on macOS.
- The directory is refreshed by the app, so names only update while it is running.

## Privacy

- No analytics and no third-party SDKs.
- The app makes these network requests outside the tunnel: the public peer list from
  `publicpeers.neilalexander.dev`, plus TCP connects to candidate peers to measure latency.
- The Web directory is fetched over Yggdrasil. DNS for names in the directory never leaves the machine.
- Your node keypair is generated on the machine and stays in `/var/lib/yggapp`.

## Third-party software

The code in this repository is MIT-licensed (see [LICENSE](LICENSE)). `yggkit/` is shared with the
[Apple app](https://github.com/prietus/yggapp) and keeps its Go module path. The service statically links these
libraries, which keep their own licenses:

| Library | License |
|---|---|
| [yggdrasil-go](https://github.com/yggdrasil-network/yggdrasil-go) | LGPLv3 with a static-linking exception |
| [ironwood](https://github.com/Arceliar/ironwood), [phony](https://github.com/Arceliar/phony) | MPL-2.0 |
| [wireguard-go](https://git.zx2c4.com/wireguard-go) (TUN), [quic-go](https://github.com/quic-go/quic-go), [hjson-go](https://github.com/hjson/hjson-go) | MIT |
| [coder/websocket](https://github.com/coder/websocket) | ISC |
| [godbus](https://github.com/godbus/dbus), [netlink](https://github.com/vishvananda/netlink) | BSD-2-Clause, Apache-2.0 |
| golang.org/x/{crypto,net,sys,text}, [edwards25519](https://filippo.io/edwards25519), [gologme/log](https://github.com/gologme/log), [bits-and-blooms](https://github.com/bits-and-blooms) | BSD |

The app is built with [gtk4-rs](https://gtk-rs.org/), [libadwaita](https://gnome.pages.gitlab.gnome.org/libadwaita/)
(LGPL, dynamically linked) and [ksni](https://github.com/iovxw/ksni).

## Acknowledgements

The Yggdrasil developers built the network and the core library. The
[Yggdrasil Web directory](http://[21e:a51c:885b:7db0:166e:927:98cd:d186]/) and its maintainers make `.ygg` names
usable, and Revertron runs the ALFIS resolvers.
