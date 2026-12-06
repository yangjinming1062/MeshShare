#!/bin/sh

if [ -n "${HOME:-}" ] && [ ! -r "$HOME/.agents/skills/meshshare/SKILL.md" ]; then
    if [ -x /usr/bin/meshshare-cli ] &&
        /usr/bin/meshshare-cli --meshshare-register-agent-skill >/dev/null 2>&1; then
        :
    elif [ -x /usr/bin/meshshare-headless-cli ]; then
        /usr/bin/meshshare-headless-cli --meshshare-register-agent-skill >/dev/null 2>&1 || :
    fi
fi
