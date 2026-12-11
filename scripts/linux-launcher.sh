#!/bin/sh
set -eu
base=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
export TURBOCULL_LIBHEIF="$base/"@HEIF_LIBRARY@
export LIBHEIF_PLUGIN_PATH="$base/lib/heif-plugins"

desktop_entry_exists() {
    [ -e "$1/applications/turbocull.desktop" ] || [ -L "$1/applications/turbocull.desktop" ]
}

desktop_content() {
    printf '[Desktop Entry]\nType=Application\nName=TurboCull\nExec="%s"\nIcon=%s\nTerminal=false\nStartupWMClass=turbocull-bin\n' \
        "$exec_path" "$icon_path"
}

manual_steps() {
    printf 'TurboCull: Could not install the desktop entry. To install it manually:\n' >&2
    printf '1. Create the directory: %s\n2. Create the file: %s\n' "$applications" "$entry" >&2
    printf '3. Put these lines in the file:\n' >&2
    desktop_content >&2
}

install_desktop_entry() {
    applications=$data_home/applications
    entry=$applications/turbocull.desktop
    case "$base" in
        *'
'*)
            printf 'TurboCull: Move the extracted folder to a path without newlines and retry.\n' >&2
            return 1
            ;;
    esac
    exec_path=$(printf '%s' "$base/turbocull" | sed 's/\\/\\\\/g; s/"/\\"/g; s/\$/\\$/g; s/`/\\`/g; s/%/%%/g; s/\\/\\\\/g')
    icon_path=$(printf '%s' "$base/turbocull.png" | sed 's/\\/\\\\/g')
    if [ ! -r "$base/turbocull.png" ]; then
        printf 'TurboCull: The bundled icon is missing. Extract the complete archive again.\n' >&2
        return 1
    fi
    if ! mkdir -p -- "$applications"; then
        manual_steps
        return 1
    fi
    if ! temporary=$(mktemp "$applications/.turbocull.XXXXXXXX"); then
        manual_steps
        return 1
    fi
    if desktop_content > "$temporary" && ln -- "$temporary" "$entry"; then
        rm -- "$temporary"
        printf 'TurboCull: Desktop entry installed at %s\n' "$entry"
        return 0
    fi
    rm -- "$temporary"
    manual_steps
    return 1
}

ensure_desktop_entry() {
    data_home=${XDG_DATA_HOME:-${HOME:+$HOME/.local/share}}
    if [ -z "$data_home" ]; then
        printf 'TurboCull: Set HOME or XDG_DATA_HOME to install the desktop entry.\n' >&2
        return
    fi
    case "$data_home" in
        /*) ;;
        *)
            printf 'TurboCull: XDG_DATA_HOME must be an absolute path to install the desktop entry.\n' >&2
            return
            ;;
    esac
    if desktop_entry_exists "$data_home"; then
        return
    fi
    directories=${XDG_DATA_DIRS:-/usr/local/share:/usr/share}
    while :; do
        directory=${directories%%:*}
        if [ -n "$directory" ] && desktop_entry_exists "$directory"; then
            return
        fi
        case "$directories" in
            *:*) directories=${directories#*:} ;;
            *) break ;;
        esac
    done
    install_desktop_entry || :
}

interactive=true
for argument do
    case "$argument" in
        --version|--check-settings|--export-icon) interactive=false ;;
    esac
done
if "$interactive"; then
    ensure_desktop_entry
fi
exec "$base/turbocull-bin" "$@"
