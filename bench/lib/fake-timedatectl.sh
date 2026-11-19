#!/bin/sh
# Bench stand-in for `timedatectl` (REGISTER P242 (3)). run.sh puts a copy into the run dir's bin/, first on the bench's PATH, with
# @ARGV_LOG@ replaced by the run dir's system-argv.log. Every call is written down, one line `timedatectl <argv>`. `show` answers a
# fixed state in the real format (properties in timedatectl's own order, `-p` / `--property` filter them, `--value` prints the values
# only): zone Asia/Tokyo (not this machine's, so a value that reached the panel is seen to come from here), NTP on and synchronized,
# the time now in that zone. Every other verb changes nothing and answers success.
echo "timedatectl $*" >>'@ARGV_LOG@'
[ "${1:-}" = show ] || exit 0
shift
props='' value=0
while [ $# -gt 0 ]; do
    case $1 in
        -p|--property) [ $# -ge 2 ] && { props="$props,$2"; shift; };;
        -p*) props="$props,${1#-p}";;
        --property=*) props="$props,${1#--property=}";;
        --value) value=1;;
    esac
    shift
done
zone=Asia/Tokyo
now=$(TZ=$zone date '+%a %Y-%m-%d %H:%M:%S %Z')
rtc=$(TZ=UTC date '+%a %Y-%m-%d %H:%M:%S %Z')
for kv in "Timezone=$zone" LocalRTC=no CanNTP=yes NTP=yes NTPSynchronized=yes "TimeUSec=$now" "RTCTimeUSec=$rtc"; do
    case ",$props," in ',,') ;; *",${kv%%=*},"*) ;; *) continue;; esac
    if [ "$value" = 1 ]; then printf '%s\n' "${kv#*=}"; else printf '%s\n' "$kv"; fi
done
