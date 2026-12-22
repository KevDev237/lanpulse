#!/bin/sh
# FR — Nettoyeur : efface les données et caches de chaque compte, sauf pendant une mise à jour.
# EN — Cleaner: erases the data and caches of every account, except during an update.
case "$1" in
  remove|purge|0)
    for home in /root /home/*; do
      rm -rf "$home/.local/share/cm.lanpulse.app" "$home/.cache/cm.lanpulse.app" "$home/.config/cm.lanpulse.app"
      rm -f "$home/.config/autostart/cm.lanpulse.app.desktop"
    done
    ;;
esac
exit 0
