# Vendored `gtk4-layer-shell` (v1.3.0)

- Upstream: https://github.com/wmww/gtk4-layer-shell (tag `v1.3.0`)
- License: MIT (see [`LICENSE`](./LICENSE))
- Pre-generated Wayland client protocol stubs under `generated/` were created with `wayland-scanner -c` so Linux builds do not require `wayland-scanner` or `wayland-protocols` at build time.
- Compiled statically by `apps/linux/build.rs`; `shim.dynamic-list` exports the 9 `wl_proxy_*` shim symbols from the `crosspaste-linux` binary so GTK4 resolves them before `libwayland-client.so.0` without `LD_PRELOAD` or external `libgtk4-layer-shell` distro packages.
