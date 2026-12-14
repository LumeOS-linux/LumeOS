#!/usr/bin/env bash
# revert.sh — switch display manager back from greetd to SDDM.
#
#   sudo ~/.config/hypr/greetd/revert.sh && sudo reboot
set -euo pipefail
[[ $EUID -eq 0 ]] || { echo "Run with sudo" >&2; exit 1; }
systemctl disable greetd.service 2>/dev/null || true
systemctl enable sddm.service
echo "SDDM re-enabled for the next boot."
