#!/bin/sh
# Observe a dogesh background helper without consuming its wait status or
# running jobs. The parent may have reaped it or left it as a zombie.
# The integration harness bounds the whole command with a 10s deadline.
case "${1-}" in
    ''|0|*[!0-9]*) exit 2 ;;
esac
while kill -0 "$1" 2>/dev/null; do
    state=$(ps -o state= -p "$1") || {
        # Reaping can race with ps. A failed ps alone is not proof of exit.
        if kill -0 "$1" 2>/dev/null; then exit 1; fi
        exit 0
    }
    case "$state" in
        *Z*) exit 0 ;;
    esac
    sleep 0.01
done
