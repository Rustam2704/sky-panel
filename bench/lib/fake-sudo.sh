#!/bin/sh
# Bench stand-in for `sudo` (REGISTER P242 (3)). run.sh puts a copy into the run dir's bin/, first on the bench's PATH, with
# @ARGV_LOG@ replaced by the run dir's system-argv.log. The panel starts `sudo -n ...` by name (the clock menu and its settings
# window, the power menu through `timeout`, the Bluetooth menu): the bench reaches the machine's real sudo and system bus, so
# here the call is only written down, one line `sudo <argv>`, and nothing runs. It answers success: it refuses nothing.
echo "sudo $*" >>'@ARGV_LOG@'
exit 0
