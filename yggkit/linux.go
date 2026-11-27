//go:build linux

package yggkit

import (
	"errors"
	"fmt"

	"github.com/yggdrasil-network/yggdrasil-go/src/tun"
)

// AttachInterface is AttachTUN for Linux: instead of adopting a descriptor
// handed over by the OS, it creates the TUN device itself (name "auto" lets
// the kernel pick), assigns the node address with its /7 prefix (which is
// also the 200::/7 route) and brings the link up. It returns the interface
// name. Needs CAP_NET_ADMIN.
func (n *Node) AttachInterface(name string) (string, error) {
	n.mu.Lock()
	defer n.mu.Unlock()
	if n.core == nil {
		return "", errors.New("node not running")
	}
	if n.tun != nil {
		return "", errors.New("tun already attached")
	}
	d := newDNSInterceptor(n.rwc, dnsAddrFor(n.core), &n.hosts, parseResolvers(defaultResolvers))
	t, err := tun.New(d, n.logger, tun.InterfaceName(name), tun.InterfaceMTU(n.rwc.MTU()))
	if err != nil {
		return "", fmt.Errorf("tun: %w", err)
	}
	n.tun, n.dns = t, d
	return t.Name(), nil
}
