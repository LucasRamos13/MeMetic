#!/usr/bin/env bash
# Abre a interface gráfica do MeMetic.
#
#   ./run.sh               compila se preciso e abre a GUI (conecta sozinha a um jogo
#                          aberto pelo memetic-launch; senão abre uma sessão local)
#   ./run.sh --local       sempre sessão local
#   ./run.sh --install     cria o atalho "MeMetic" no menu de aplicativos
#   ./run.sh --uninstall   remove o atalho
#   ./run.sh --steam       mostra a linha para as opções de inicialização da Steam
set -euo pipefail

ROOT="$(cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")" && pwd)"
BIN="$ROOT/target/release"
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_THEME="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor"
PNG_SIZES=(48 64 128 256)

refresh_menus() {
    update-desktop-database "$APPS" 2>/dev/null || true
    gtk-update-icon-cache -q -t "$ICON_THEME" 2>/dev/null || true
    # KDE Plasma: rebuild the menu/icon cache so the entry shows up immediately.
    for k in kbuildsycoca6 kbuildsycoca5; do
        command -v "$k" >/dev/null && { "$k" >/dev/null 2>&1 || true; break; }
    done
}

build_if_needed() {
    local gui="$BIN/memetic-gui"
    if [[ ! -x "$gui" ]] || [[ -n "$(find "$ROOT/crates" "$ROOT/Cargo.toml" "$ROOT/Cargo.lock" -newer "$gui" -print -quit 2>/dev/null)" ]]; then
        if ! command -v cargo >/dev/null; then
            echo "MeMetic: o Rust (cargo) não está instalado. No CachyOS/Arch: sudo pacman -S rustup && rustup default stable" >&2
            exit 1
        fi
        echo "MeMetic: compilando (só na primeira vez ou quando o código mudar)…" >&2
        (cd "$ROOT" && cargo build --release --bins)
    fi
}

case "${1:-}" in
    --install)
        build_if_needed
        mkdir -p "$APPS" "$ICON_THEME/scalable/apps"
        # Absolute icon path in the .desktop file: some sessions (e.g. KDE with an
        # XDG_DATA_DIRS that omits ~/.local/share) never look in the user icon theme.
        cp "$ROOT/assets/memetic.svg" "$ICON_THEME/scalable/apps/memetic.svg"
        # Raster sizes for places that don't render SVG.
        if command -v rsvg-convert >/dev/null; then
            for s in "${PNG_SIZES[@]}"; do
                mkdir -p "$ICON_THEME/${s}x${s}/apps"
                rsvg-convert -w "$s" -h "$s" "$ROOT/assets/memetic.svg" -o "$ICON_THEME/${s}x${s}/apps/memetic.png"
            done
        fi
        cat > "$APPS/memetic.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=MeMetic
GenericName=Editor de memória para jogos
Comment=Busca, congela e edita valores na memória de jogos
Exec="$ROOT/run.sh"
Icon=$ICON_THEME/scalable/apps/memetic.svg
Terminal=false
Categories=Game;
Keywords=cheat;memory;scanner;trainer;
StartupWMClass=memetic
DESKTOP
        refresh_menus
        echo "Atalho criado: procure \"MeMetic\" no menu de aplicativos."
        exit 0
        ;;
    --uninstall)
        rm -f "$APPS/memetic.desktop" "$ICON_THEME/scalable/apps/memetic.svg"
        for s in "${PNG_SIZES[@]}"; do rm -f "$ICON_THEME/${s}x${s}/apps/memetic.png"; done
        refresh_menus
        echo "Atalho removido."
        exit 0
        ;;
    --steam)
        build_if_needed
        echo "Steam → Propriedades do jogo → Opções de inicialização:"
        echo "  \"$BIN/memetic-launch\" %command%"
        echo "Com tabela e atalhos globais:"
        echo "  \"$BIN/memetic-launch\" --hotkeys --table /caminho/tabela.mmt %command%"
        exit 0
        ;;
    -h|--help)
        sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
        exit 0
        ;;
esac

build_if_needed
exec "$BIN/memetic-gui" "$@"
