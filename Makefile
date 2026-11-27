# Builds and installs YggApp for Linux: the yggappd service (Go) and the
# desktop app (Rust, GTK 4).
PREFIX  ?= /usr
DESTDIR ?=
UNITDIR ?= $(PREFIX)/lib/systemd/system

YGGVER  := $(shell cd yggkit && go list -m -f '{{.Version}}' github.com/yggdrasil-network/yggdrasil-go 2>/dev/null)
VERPKG  := github.com/yggdrasil-network/yggdrasil-go/src/version
LDFLAGS := -s -w -X $(VERPKG).buildName=yggdrasil -X $(VERPKG).buildVersion=$(YGGVER:v%=%)
ICONS   := data/icons/hicolor

.PHONY: all daemon app test install uninstall clean

all: daemon app

daemon:
	cd yggkit && CGO_ENABLED=0 go build -trimpath -ldflags '$(LDFLAGS)' -o ../build/yggappd ./cmd/yggappd

app:
	cargo build --release

# Go core (with the race detector) and the app's unit tests.
test:
	cd yggkit && go vet ./... && go test -race ./...
	cargo test

install:
	install -Dm755 build/yggappd $(DESTDIR)$(PREFIX)/bin/yggappd
	install -Dm755 target/release/yggapp $(DESTDIR)$(PREFIX)/bin/yggapp
	install -Dm644 data/yggappd.service $(DESTDIR)$(UNITDIR)/yggappd.service
	install -Dm644 data/com.prietus.yggapp.desktop $(DESTDIR)$(PREFIX)/share/applications/com.prietus.yggapp.desktop
	install -Dm644 $(ICONS)/scalable/apps/com.prietus.yggapp.svg $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/com.prietus.yggapp.svg
	install -Dm644 -t $(DESTDIR)$(PREFIX)/share/icons/hicolor/symbolic/apps $(ICONS)/symbolic/apps/*.svg

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/yggappd $(DESTDIR)$(PREFIX)/bin/yggapp $(DESTDIR)$(UNITDIR)/yggappd.service
	rm -f $(DESTDIR)$(PREFIX)/share/applications/com.prietus.yggapp.desktop
	rm -f $(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/com.prietus.yggapp.svg
	rm -f $(DESTDIR)$(PREFIX)/share/icons/hicolor/symbolic/apps/yggapp-*connected-symbolic.svg

clean:
	rm -rf build target
