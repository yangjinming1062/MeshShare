#!/bin/sh

if [ -n "${SUDO_USER:-}" ] && [ "$SUDO_USER" != root ]; then
    runuser -u "$SUDO_USER" -- /usr/bin/meshshare-cli --meshshare-register-agent-skill || :
fi
