#!/system/bin/sh
# Runs in Android as adb's shell user, once Android is up. system_server starts these services beside
# its main thread, so each has to be there as if the main thread had started it, and the large ones
# have to answer. A service for a feature the image lacks is looked for only when it has the feature.
#
# Ends with 0 when none is missing.
exec 2>&1
missing=0

there() {
    for service in "$@"; do
        case "$(service check "$service")" in
            *": found") echo "$service is there" ;;
            *) echo "$service is not there"; missing=1 ;;
        esac
    done
}
with() {
    if pm has-feature "$1" > /dev/null; then there "$2"; else echo "no $1, so no $2"; fi
}
# What a service says of itself, which takes its own locks and threads. A name dumpsys does not find,
# or one that does not answer in time, leaves a line that says so.
answers() {
    said=$(dumpsys -t 60 "$1")
    case "$said" in
        "" | *"Can't find service"* | *"DUMP TIMEOUT"*) echo "$1 does not answer"; missing=1 ;;
        *) echo "$1 answers" ;;
    esac
}

there netstats netpolicy pac_proxy connectivity connectivity_native ipsec servicediscovery \
    vpn_management vcn_management audio safety_center app_search
with android.hardware.wifi wifi
with android.hardware.wifi wifiscanner
with android.hardware.wifi.rtt wifirtt
with android.hardware.wifi.aware wifiaware
with android.hardware.wifi.direct wifip2p
with android.hardware.ethernet ethernet
with android.hardware.thread_network thread_network
# Health Connect has no service on a device that says it is a PC.
if ! pm has-feature android.hardware.type.pc > /dev/null; then
    there healthconnect
fi
for service in netstats netpolicy connectivity audio; do answers "$service"; done
if pm has-feature android.hardware.wifi > /dev/null; then answers wifi; fi
exit $missing
