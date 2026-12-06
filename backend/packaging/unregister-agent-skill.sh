#!/bin/sh

case "${1:-}" in
    remove|0)
        if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then
            runuser -u "$SUDO_USER" -- /usr/bin/meshshare-cli --meshshare-unregister-agent-skill || :
            if [ -x /usr/bin/meshshare-headless-cli ]; then
                runuser -u "$SUDO_USER" -- /usr/bin/meshshare-headless-cli --meshshare-register-agent-skill || :
            fi
        fi
        ;;
esac
