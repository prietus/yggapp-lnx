package main

import (
	"context"
	"fmt"
	"net"
	"time"

	"github.com/godbus/dbus/v5"
	"github.com/vishvananda/netlink"
	"golang.org/x/sys/unix"
)

// alfisZones are the ALFIS (blockchain DNS) zones. Only lookups for these go
// to the in-tunnel resolver; everything else keeps using the normal DNS.
var alfisZones = []string{"ygg", "anon", "btn", "conf", "index", "merch", "mirror", "mob", "screen", "srv"}

type linkDNS struct {
	Family  int32
	Address []byte
}

type linkDomain struct {
	Domain      string
	RoutingOnly bool
}

// setSplitDNS tells systemd-resolved to send the ALFIS zones, and nothing
// else, to the resolver inside the tunnel. resolved forgets the settings by
// itself when the interface goes away.
func setSplitDNS(ifname, dnsAddr string) error {
	link, err := net.InterfaceByName(ifname)
	if err != nil {
		return err
	}
	ip := net.ParseIP(dnsAddr).To16()
	if ip == nil {
		return fmt.Errorf("bad resolver address %q", dnsAddr)
	}
	conn, err := dbus.SystemBus()
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	obj := conn.Object("org.freedesktop.resolve1", "/org/freedesktop/resolve1")
	const mgr = "org.freedesktop.resolve1.Manager."
	idx := int32(link.Index)

	domains := make([]linkDomain, len(alfisZones))
	for i, z := range alfisZones {
		domains[i] = linkDomain{z, true} // routing-only: not a search suffix
	}
	calls := []struct {
		method string
		arg    any
	}{
		{"SetLinkDNS", []linkDNS{{unix.AF_INET6, ip}}},
		{"SetLinkDomains", domains},
		{"SetLinkDefaultRoute", false},
		// .ygg names aren't signed, and mDNS/LLMNR have no business here.
		{"SetLinkDNSSEC", "no"},
		{"SetLinkLLMNR", "no"},
		{"SetLinkMulticastDNS", "no"},
	}
	for _, c := range calls {
		if err := obj.CallWithContext(ctx, mgr+c.method, 0, idx, c.arg).Err; err != nil {
			return fmt.Errorf("systemd-resolved %s: %w", c.method, err)
		}
	}
	return nil
}

// watchSystem calls retry when peer connections are probably dead: the
// machine woke from sleep, or the default route / an address changed
// (new Wi-Fi, cable unplugged, …). ownLink names the tunnel interface, whose
// own changes are ignored.
func watchSystem(done <-chan struct{}, ownLink func() string, retry func(reason string)) {
	kick := make(chan string, 1)
	poke := func(reason string) {
		select {
		case kick <- reason:
		default:
		}
	}

	// Debounce: a network change is a burst of netlink messages.
	go func() {
		for {
			select {
			case <-done:
				return
			case reason := <-kick:
				t := time.NewTimer(2 * time.Second)
			settle:
				for {
					select {
					case <-done:
						t.Stop()
						return
					case <-kick:
					case <-t.C:
						break settle
					}
				}
				retry(reason)
			}
		}
	}()

	isOwn := func(index int) bool {
		name := ownLink()
		if name == "" {
			return false
		}
		l, err := net.InterfaceByIndex(index)
		return err == nil && l.Name == name
	}

	addrs := make(chan netlink.AddrUpdate, 16)
	if err := netlink.AddrSubscribe(addrs, done); err == nil {
		go func() {
			for u := range addrs {
				// Link-local churn (router advertisements) isn't a network change.
				if isOwn(u.LinkIndex) || u.LinkAddress.IP.IsLinkLocalUnicast() {
					continue
				}
				poke("network changed")
			}
		}()
	} else {
		logf("netlink address watch: %v", err)
	}

	routes := make(chan netlink.RouteUpdate, 16)
	if err := netlink.RouteSubscribe(routes, done); err == nil {
		go func() {
			for u := range routes {
				isDefault := u.Dst == nil || u.Dst.IP.IsUnspecified()
				if !isDefault || isOwn(u.LinkIndex) {
					continue
				}
				poke("network changed")
			}
		}()
	} else {
		logf("netlink route watch: %v", err)
	}

	// logind announces resume with PrepareForSleep(false).
	if conn, err := dbus.ConnectSystemBus(); err == nil {
		err := conn.AddMatchSignal(
			dbus.WithMatchInterface("org.freedesktop.login1.Manager"),
			dbus.WithMatchMember("PrepareForSleep"),
		)
		if err != nil {
			logf("logind watch: %v", err)
			conn.Close()
			return
		}
		sig := make(chan *dbus.Signal, 4)
		conn.Signal(sig)
		go func() {
			defer conn.Close()
			for {
				select {
				case <-done:
					return
				case s := <-sig:
					if s == nil {
						return
					}
					if len(s.Body) == 1 {
						if sleeping, ok := s.Body[0].(bool); ok && !sleeping {
							poke("woke from sleep")
						}
					}
				}
			}
		}()
	} else {
		logf("system bus: %v", err)
	}
}
