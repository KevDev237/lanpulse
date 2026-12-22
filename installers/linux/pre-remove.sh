#!/bin/sh
# FR — Retire le service et ses règles réseau, sauf pendant une mise à jour (« upgrade » ou 1).
# EN — Removes the service and its network rules, except during an update ("upgrade" or 1).
case "$1" in
  remove|purge|0) /usr/bin/lanpulse-agent uninstall || true ;;
esac
exit 0
