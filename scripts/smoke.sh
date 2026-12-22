#!/bin/sh
# Smoke de punta a punta del TUI real en una PTY propia (sin tmux).
# Lanza el binario, escribe teclas crudas y verifica la pantalla con vt100.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)

exec cargo test --manifest-path "$ROOT/Cargo.toml" --test smoke -- --test-threads=1
