package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/prietus/yggapp/yggkit"
)

// request is one line of JSON from a client; the reply is always a status.
type request struct {
	Op    string            `json:"op"`
	URI   string            `json:"uri,omitempty"`
	Value bool              `json:"value,omitempty"`
	Hosts map[string]string `json:"hosts,omitempty"`
}

type status struct {
	State       string   `json:"state"` // "disconnected" | "connected"
	AutoConnect bool     `json:"autoConnect"`
	Peers       []string `json:"peers"` // configured peer URIs
	// Address is the last known one while disconnected.
	Address        string          `json:"address"`
	Subnet         string          `json:"subnet"`
	PublicKey      string          `json:"publicKey"`
	Interface      string          `json:"interface"`
	Live           json.RawMessage `json:"live"` // peers as the core sees them
	DNSAddress     string          `json:"dnsAddress"`
	SplitDNSError  string          `json:"splitDnsError,omitempty"`
	HostCount      int             `json:"hostCount"`
	HostNames      []string        `json:"hostNames,omitempty"` // only for op "hosts"
	HostsUpdated   int64           `json:"hostsUpdated"`
	RoutingEntries int             `json:"routingEntries"`
	Version        string          `json:"version"`
	Error          string          `json:"error,omitempty"`
}

var peerSchemes = []string{"tcp", "tls", "quic", "ws", "wss"}

type coreLogger struct{}

func (coreLogger) Log(line string) {
	if line = strings.TrimSpace(line); line != "" {
		logf("core: %s", line)
	}
}

type daemon struct {
	mu       sync.Mutex
	store    store
	st       state
	node     *yggkit.Node
	ifname   string // wanted TUN name
	link     string // actual TUN name while connected
	splitErr string
}

func newDaemon(s store, ifname string) (*daemon, error) {
	st, err := s.load()
	if err != nil {
		return nil, fmt.Errorf("state: %w", err)
	}
	d := &daemon{store: s, st: st, node: yggkit.NewNode(), ifname: ifname}
	d.loadHosts()
	return d, nil
}

func (d *daemon) loadHosts() {
	b, _ := json.Marshal(d.st.Hosts)
	if err := d.node.SetHostsJSON(string(b)); err != nil {
		logf("hosts: %v", err)
		return
	}
	logf("hosts: %d names loaded", d.node.HostCount())
}

func (d *daemon) save() {
	if err := d.store.save(d.st); err != nil {
		logf("saving state: %v", err)
	}
}

// linkName is the tunnel interface while connected, "" otherwise.
func (d *daemon) linkName() string {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.link
}

func (d *daemon) retryPeers(reason string) {
	if d.node.IsRunning() {
		logf("%s: retrying peers", reason)
		d.node.RetryPeers()
	}
}

// config loads (or creates on first run) the node config and injects the peers.
func (d *daemon) config() (string, error) {
	cfg, ok, err := d.store.loadConfig()
	if err != nil {
		return "", err
	}
	if !ok {
		if cfg, err = yggkit.GenerateConfig(); err != nil {
			return "", err
		}
		if err := d.store.saveConfig(cfg); err != nil {
			return "", err
		}
		logf("generated a new node key")
	}
	var dict map[string]any
	if err := json.Unmarshal([]byte(cfg), &dict); err != nil {
		return "", fmt.Errorf("stored config is not a JSON object: %w", err)
	}
	dict["Peers"] = d.st.Peers
	merged, err := json.Marshal(dict)
	return string(merged), err
}

func (d *daemon) connect() error {
	if d.node.IsRunning() {
		return nil
	}
	cfg, err := d.config()
	if err != nil {
		return fmt.Errorf("config: %w", err)
	}
	if err := d.node.Start(cfg, coreLogger{}); err != nil {
		return err
	}
	link, err := d.node.AttachInterface(d.ifname)
	if err != nil {
		_ = d.node.Stop()
		return err
	}
	d.link = link
	d.st.LastAddress = d.node.Address()
	logf("node up at %s on %s, mtu %d", d.st.LastAddress, link, d.node.MTU())

	// Without split DNS the tunnel still works by address, so don't fail.
	d.splitErr = ""
	if err := setSplitDNS(link, d.node.DNSAddress()); err != nil {
		d.splitErr = err.Error()
		logf("split DNS: %v", err)
	} else {
		logf("dns: %s for %d zones", d.node.DNSAddress(), len(alfisZones))
	}
	return nil
}

func (d *daemon) disconnect() {
	if !d.node.IsRunning() {
		return
	}
	_ = d.node.Stop() // closing the TUN removes the link, its route and its DNS
	d.link, d.splitErr = "", ""
	logf("node stopped")
}

func (d *daemon) handle(r request) status {
	d.mu.Lock()
	defer d.mu.Unlock()
	var err error
	names := false
	switch r.Op {
	case "status":
	case "hosts":
		names = true
	case "connect":
		d.st.Wanted = true
		err = d.connect()
		d.save()
	case "disconnect":
		d.st.Wanted = false
		d.disconnect()
		d.save()
	case "setAutoConnect":
		d.st.AutoConnect = r.Value
		d.save()
	case "addPeer":
		err = d.addPeer(strings.TrimSpace(r.URI))
	case "removePeer":
		d.removePeer(r.URI)
	case "retryPeers":
		d.node.RetryPeers()
	case "setHosts":
		if r.Hosts == nil {
			r.Hosts = map[string]string{}
		}
		d.st.Hosts = r.Hosts
		d.st.HostsUpdated = time.Now().Unix()
		d.loadHosts()
		d.save()
	default:
		err = fmt.Errorf("unknown op %q", r.Op)
	}
	s := d.status(names)
	if err != nil {
		s.Error = err.Error()
	}
	return s
}

func (d *daemon) addPeer(uri string) error {
	if uri == "" || slices.Contains(d.st.Peers, uri) {
		return nil
	}
	u, err := url.Parse(uri)
	if err != nil || u.Hostname() == "" || u.Port() == "" || !slices.Contains(peerSchemes, u.Scheme) {
		return errors.New("Peer URI must look like tls://host:port")
	}
	d.st.Peers = append(d.st.Peers, uri)
	d.save()
	if d.node.IsRunning() {
		return d.node.AddPeer(uri)
	}
	return nil
}

func (d *daemon) removePeer(uri string) {
	d.st.Peers = slices.DeleteFunc(d.st.Peers, func(p string) bool { return p == uri })
	d.save()
	if d.node.IsRunning() {
		// Removing a peer the node doesn't have is not worth showing.
		if err := d.node.RemovePeer(uri); err != nil {
			logf("remove %s: %v", uri, err)
		}
	}
}

func (d *daemon) status(names bool) status {
	s := status{
		State:        "disconnected",
		AutoConnect:  d.st.AutoConnect,
		Peers:        append([]string{}, d.st.Peers...),
		Address:      d.st.LastAddress,
		Live:         json.RawMessage("[]"),
		HostCount:    d.node.HostCount(),
		HostsUpdated: d.st.HostsUpdated,
		Version:      yggkit.Version(),
	}
	if names {
		s.HostNames = make([]string, 0, len(d.st.Hosts))
		for n := range d.st.Hosts {
			s.HostNames = append(s.HostNames, strings.ToLower(n))
		}
		slices.Sort(s.HostNames)
	}
	if d.node.IsRunning() {
		s.State = "connected"
		s.Address = d.node.Address()
		s.Subnet = d.node.Subnet()
		s.PublicKey = d.node.PublicKey()
		s.Interface = d.link
		s.Live = json.RawMessage(d.node.PeersJSON())
		s.DNSAddress = d.node.DNSAddress()
		s.SplitDNSError = d.splitErr
		s.RoutingEntries = d.node.RoutingEntries()
	}
	return s
}
