package main

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
)

// state is everything that must survive a restart. On macOS the app keeps
// this and hands it to the tunnel extension; here the daemon owns it, so a
// tunnel started at boot (no app running) has its peers and names.
type state struct {
	Peers        []string          `json:"peers"`
	Hosts        map[string]string `json:"hosts"`
	HostsUpdated int64             `json:"hostsUpdated"` // unix seconds, 0 = never
	// AutoConnect: bring the tunnel up when the daemon starts (boot).
	AutoConnect bool `json:"autoConnect"`
	// Wanted is the user's last explicit choice, so a manual disconnect
	// stays off across restarts even with AutoConnect on.
	Wanted      bool   `json:"wanted"`
	LastAddress string `json:"lastAddress"`
}

type store struct {
	dir string
}

func (s store) statePath() string  { return filepath.Join(s.dir, "state.json") }
func (s store) configPath() string { return filepath.Join(s.dir, "node-config.json") }

func (s store) load() (state, error) {
	st := state{AutoConnect: true, Hosts: map[string]string{}}
	b, err := os.ReadFile(s.statePath())
	if errors.Is(err, os.ErrNotExist) {
		return st, nil
	}
	if err != nil {
		return st, err
	}
	if err := json.Unmarshal(b, &st); err != nil {
		return st, err
	}
	if st.Hosts == nil {
		st.Hosts = map[string]string{}
	}
	return st, nil
}

func (s store) save(st state) error {
	b, err := json.MarshalIndent(st, "", "  ")
	if err != nil {
		return err
	}
	return writeAtomic(s.statePath(), b, 0o600)
}

// loadConfig returns the node config (it holds the ed25519 private key),
// readable by root only. ok is false when there is none yet.
func (s store) loadConfig() (cfg string, ok bool, err error) {
	b, err := os.ReadFile(s.configPath())
	if errors.Is(err, os.ErrNotExist) {
		return "", false, nil
	}
	return string(b), err == nil, err
}

func (s store) saveConfig(cfg string) error {
	return writeAtomic(s.configPath(), []byte(cfg), 0o600)
}

func writeAtomic(path string, data []byte, mode os.FileMode) error {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return err
	}
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, data, mode); err != nil {
		return err
	}
	return os.Rename(tmp, path)
}
