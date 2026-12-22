#!/bin/sh
# FR — Installe le service LanPulse pour l'utilisateur qui lance l'installation.
# EN — Installs the LanPulse service for the user running the installation.
OWNER_UID="${SUDO_UID:-${PKEXEC_UID:-}}"
[ -n "$OWNER_UID" ] || OWNER_UID="$(id -u "$(logname 2>/dev/null)" 2>/dev/null)"
[ -n "$OWNER_UID" ] || OWNER_UID="$(awk -F: '$3 >= 1000 && $3 < 65000 { print $3; exit }' /etc/passwd)"
/usr/bin/lanpulse-agent install --owner-uid "${OWNER_UID:-1000}" || true
exit 0
