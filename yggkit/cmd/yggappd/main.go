// yggappd is the privileged half of YggApp on Linux: it runs the Yggdrasil
// node, owns the TUN device and the split-DNS setup, and takes orders from
// the desktop app over a Unix socket. It is the counterpart of the packet
// tunnel extension on iOS and macOS.
package main

import (
	"bufio"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"log"
	"net"
	"os"
	"os/signal"
	"os/user"
	"path/filepath"
	"strconv"
	"syscall"
)

const defaultSocket = "/run/yggapp/yggappd.sock"

func logf(format string, args ...any) { log.Printf(format, args...) }

func main() {
	log.SetFlags(0) // journald adds timestamps
	if len(os.Args) > 1 && os.Args[1] == "ctl" {
		os.Exit(ctl(os.Args[2:]))
	}

	socket := flag.String("socket", defaultSocket, "control socket path")
	stateDir := flag.String("state", "/var/lib/yggapp", "directory for the node key and settings")
	ifname := flag.String("ifname", "ygg0", `TUN interface name ("auto" lets the kernel choose)`)
	group := flag.String("group", "", "group allowed to use the control socket (default: first of yggapp, wheel, sudo)")
	flag.Parse()

	d, err := newDaemon(store{dir: *stateDir}, *ifname)
	if err != nil {
		log.Fatal(err)
	}

	ln, err := listen(*socket, *group)
	if err != nil {
		log.Fatal(err)
	}
	defer os.Remove(*socket)

	done := make(chan struct{})
	watchSystem(done, d.linkName, d.retryPeers)

	// "Connect automatically": come back up at boot unless the user turned it off.
	if d.st.AutoConnect && d.st.Wanted {
		if s := d.handle(request{Op: "connect"}); s.Error != "" {
			logf("auto-connect: %s", s.Error)
		}
	}

	go func() {
		for {
			c, err := ln.Accept()
			if err != nil {
				if errors.Is(err, net.ErrClosed) {
					return
				}
				logf("accept: %v", err)
				continue
			}
			go serve(c, d)
		}
	}()

	sig := make(chan os.Signal, 1)
	signal.Notify(sig, syscall.SIGINT, syscall.SIGTERM)
	<-sig
	close(done)
	ln.Close()
	// Stop the node but keep "wanted", so the tunnel returns on the next start.
	d.mu.Lock()
	d.disconnect()
	d.mu.Unlock()
}

// listen creates the control socket, usable by root and one group.
func listen(path, group string) (net.Listener, error) {
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return nil, err
	}
	if c, err := net.Dial("unix", path); err == nil {
		c.Close()
		return nil, fmt.Errorf("another yggappd is already listening on %s", path)
	}
	_ = os.Remove(path)
	old := syscall.Umask(0o177)
	ln, err := net.Listen("unix", path)
	syscall.Umask(old)
	if err != nil {
		return nil, err
	}
	candidates := []string{"yggapp", "wheel", "sudo"}
	if group != "" {
		candidates = []string{group}
	}
	for _, name := range candidates {
		g, err := user.LookupGroup(name)
		if err != nil {
			continue
		}
		gid, _ := strconv.Atoi(g.Gid)
		if err := os.Chown(path, 0, gid); err != nil {
			logf("socket group %s: %v", name, err)
			break
		}
		if err := os.Chmod(path, 0o660); err != nil {
			logf("socket mode: %v", err)
		}
		logf("control socket %s (root and group %s)", path, name)
		return ln, nil
	}
	logf("control socket %s (root only: none of the groups %v exist)", path, candidates)
	return ln, nil
}

func serve(c net.Conn, d *daemon) {
	defer c.Close()
	sc := bufio.NewScanner(c)
	sc.Buffer(make([]byte, 64<<10), 8<<20) // a name table is one long line
	enc := json.NewEncoder(c)
	for sc.Scan() {
		var r request
		var s status
		if err := json.Unmarshal(sc.Bytes(), &r); err != nil {
			s = d.handle(request{Op: "status"})
			s.Error = "bad request: " + err.Error()
		} else {
			s = d.handle(r)
		}
		if err := enc.Encode(s); err != nil {
			return
		}
	}
}

// ctl is a tiny command-line client: yggappd ctl status|up|down|retry|add URI|rm URI|auto on|off
func ctl(args []string) int {
	fs := flag.NewFlagSet("ctl", flag.ExitOnError)
	socket := fs.String("socket", defaultSocket, "control socket path")
	fs.Usage = func() {
		fmt.Fprintln(os.Stderr, "usage: yggappd ctl [-socket PATH] status|up|down|retry|add URI|rm URI|auto on|off")
	}
	_ = fs.Parse(args)
	var r request
	switch cmd, arg := fs.Arg(0), fs.Arg(1); cmd {
	case "status", "":
		r.Op = "status"
	case "up":
		r.Op = "connect"
	case "down":
		r.Op = "disconnect"
	case "retry":
		r.Op = "retryPeers"
	case "add":
		r.Op, r.URI = "addPeer", arg
	case "rm":
		r.Op, r.URI = "removePeer", arg
	case "auto":
		r.Op, r.Value = "setAutoConnect", arg == "on"
	default:
		fs.Usage()
		return 2
	}
	c, err := net.Dial("unix", *socket)
	if err != nil {
		fmt.Fprintln(os.Stderr, "yggappd is not reachable:", err)
		return 1
	}
	defer c.Close()
	if err := json.NewEncoder(c).Encode(r); err != nil {
		fmt.Fprintln(os.Stderr, err)
		return 1
	}
	var s status
	if err := json.NewDecoder(c).Decode(&s); err != nil {
		fmt.Fprintln(os.Stderr, err)
		return 1
	}
	out, _ := json.MarshalIndent(s, "", "  ")
	fmt.Println(string(out))
	if s.Error != "" {
		return 1
	}
	return 0
}
