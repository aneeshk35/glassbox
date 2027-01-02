#!/usr/bin/env bash
# Measures glassbox-app's memory and CPU on macOS and Linux, idle and while demos play: the
# counterpart of scripts/measure-ram.ps1 (Windows).
#
# Starts glassbox-app on an IPC endpoint and data folder of its own (in a temporary folder, so
# hooks of Claude Code chats running on the same machine cannot reach it and your settings are
# not touched), waits, samples its memory once a second, plays `glassbox demo` scenarios against
# it, prints a table and stops the app. Exits 1 when a phase goes over the memory budget (idle
# under 60 MB, active under 160 MB; 100 and 240 MB on a physical Mac, whose Retina window and GPU
# driver take more; see docs/PERFORMANCE.md).
#
# The app opens a real window at its default 1280x760 size. On Linux without a display
# (no DISPLAY or WAYLAND_DISPLAY), the script runs itself again under `xvfb-run`.
#
# Memory columns (MB = 1,048,576 bytes, as in measure-ram.ps1):
#   private  macOS: the physical footprint (`footprint`, Activity Monitor's "Memory"; RSS when
#            `footprint` is missing). Linux: RssAnon + RssShmem from /proc (memory only this
#            process holds, the closest to Windows' private working set).
#   rss      resident set size, shared pages (libraries, mapped drivers) included.
# The budgets apply to the private column.
#
# Usage:
#   cargo build --release
#   scripts/measure-ram.sh                                  # idle, code demo, city demo
#   scripts/measure-ram.sh --app-args --hud --demos city --label hud
#   scripts/measure-ram.sh --demos "all all all" --speed 50 --quiet --label soak
#   scripts/measure-ram.sh --demos "chats research" --popouts 2 --label chats
#   scripts/measure-ram.sh --no-budget                       # report only, never fail
#
# Options:
#   --bin DIR             folder with glassbox-app and glassbox (default: the workspace's release
#                         build, $CARGO_TARGET_DIR/release or target/release)
#   --app-args "ARGS"     extra arguments for glassbox-app (e.g. "--hud", "--graphics gl")
#   --idle-wait SECS      wait after start before the idle samples (default 60)
#   --samples N           one-second samples per phase (default 30)
#   --demos "LIST"        demo scenarios to play in order (code city agents research chats all;
#                         default "code city")
#   --speed X             demo playback speed, 0.1 to 50 (default 1)
#   --label NAME          prefix for the result lines (default "default")
#   --quiet               play the demos back to back without sampling during them, then measure
#                         once at the end
#   --popouts N           chats to pop out into windows of their own as they appear (max 6)
#   --idle-budget MB      idle budget (default 60; 100 on a physical Mac)
#   --active-budget MB    budget while and after demos play (default 160; 240 on a physical Mac)
#   --no-budget           only report; never exit 1 for memory
set -euo pipefail

script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
  bin_dir="$CARGO_TARGET_DIR/release"
else
  bin_dir="$script_dir/../target/release"
fi
app_args=""
idle_wait=60
samples=30
demos="code city"
speed=1
label=default
quiet=0
popouts=0
idle_budget=60
active_budget=160
# A physical Mac draws at Retina scale and its GPU driver holds memory for a few seconds after each
# redraw. Virtual Macs (GitHub's runners) do neither, so they keep the stricter budgets.
if [[ "$(uname -s)" == Darwin && "$(sysctl -n kern.hv_vmm_present 2> /dev/null || echo 0)" == 0 ]]; then
  idle_budget=100
  active_budget=240
fi
check_budget=1

need() {
  if [[ $# -lt 2 ]]; then
    echo "measure-ram: $1 needs a value" >&2
    exit 2
  fi
}

# Kept for the xvfb-run restart. Expanded as ${a[@]+"${a[@]}"} below: bash 3.2 (macOS) treats
# "${a[@]}" of an empty array as unbound under set -u.
orig_args=("$@")
while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin) need "$@"; bin_dir=$2; shift 2 ;;
    --app-args) need "$@"; app_args=$2; shift 2 ;;
    --idle-wait) need "$@"; idle_wait=$2; shift 2 ;;
    --samples) need "$@"; samples=$2; shift 2 ;;
    --demos) need "$@"; demos=$2; shift 2 ;;
    --speed) need "$@"; speed=$2; shift 2 ;;
    --label) need "$@"; label=$2; shift 2 ;;
    --quiet) quiet=1; shift ;;
    --popouts) need "$@"; popouts=$2; shift 2 ;;
    --idle-budget) need "$@"; idle_budget=$2; shift 2 ;;
    --active-budget) need "$@"; active_budget=$2; shift 2 ;;
    --no-budget) check_budget=0; shift ;;
    -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
    *) echo "measure-ram: unknown option $1 (see --help)" >&2; exit 2 ;;
  esac
done

for n in "$idle_wait" "$samples" "$popouts" "$idle_budget" "$active_budget"; do
  if ! [[ "$n" =~ ^[0-9]+$ ]]; then
    echo "measure-ram: '$n' is not a whole number" >&2
    exit 2
  fi
done

os=$(uname -s)
case "$os" in
  Darwin|Linux) ;;
  *) echo "measure-ram: $os is not supported here (on Windows use scripts/measure-ram.ps1)" >&2; exit 2 ;;
esac

# Linux without a display: run again under a virtual X server.
if [[ "$os" == Linux && -z "${DISPLAY:-}" && -z "${WAYLAND_DISPLAY:-}" ]]; then
  if [[ -n "${GLASSBOX_MEASURE_UNDER_XVFB:-}" ]]; then
    echo "measure-ram: still no display under xvfb-run" >&2
    exit 2
  fi
  if ! command -v xvfb-run > /dev/null; then
    echo "measure-ram: no display and no xvfb-run (install the xvfb package)" >&2
    exit 2
  fi
  export GLASSBOX_MEASURE_UNDER_XVFB=1
  exec xvfb-run -a -s "-screen 0 1920x1080x24" bash "$0" ${orig_args[@]+"${orig_args[@]}"}
fi

app_exe="$bin_dir/glassbox-app"
cli_exe="$bin_dir/glassbox"
for exe in "$app_exe" "$cli_exe"; do
  if [[ ! -x "$exe" ]]; then
    echo "measure-ram: $exe not found (cargo build --release, or pass --bin)" >&2
    exit 2
  fi
done

work=$(mktemp -d "${TMPDIR:-/tmp}/glassbox-ram.XXXXXX")
mkdir -p "$work/data"
# Its own endpoint and data folder: the user's running app, settings and chats stay out of it.
export GLASSBOX_SOCKET="$work/glassbox.sock"
export GLASSBOX_DATA_DIR="$work/data"
app_pid=""

cleanup() {
  if [[ -n "$app_pid" ]] && kill -0 "$app_pid" 2> /dev/null; then
    kill "$app_pid" 2> /dev/null || true
    for _ in 1 2 3 4 5 6 7 8 9 10; do
      kill -0 "$app_pid" 2> /dev/null || break
      sleep 0.2
    done
    kill -9 "$app_pid" 2> /dev/null || true
    echo "stopped pid $app_pid"
  fi
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

clk_tck=$(getconf CLK_TCK 2> /dev/null || echo 100)

# "<private KiB> <rss KiB>" of the app, or nothing once it has exited.
mem_kib() {
  if [[ "$os" == Linux ]]; then
    [[ -r "/proc/$app_pid/status" ]] || return 0
    awk '/^VmRSS:/ {rss = $2} /^RssAnon:/ {anon = $2} /^RssShmem:/ {shm = $2}
         END { if (rss != "") print anon + shm, rss }' "/proc/$app_pid/status"
  else
    local rss fp
    rss=$(ps -o rss= -p "$app_pid" 2> /dev/null | tr -d ' ') || return 0
    [[ -n "$rss" ]] || return 0
    fp=""
    if command -v footprint > /dev/null; then
      # "glassbox-app [123]: 64-bit    Footprint: 52 MB (16384 bytes per page)"
      fp=$(footprint "$app_pid" 2> /dev/null | awk '
        /Footprint:/ {
          for (i = 1; i < NF; i++) if ($i == "Footprint:") {
            v = $(i + 1); u = $(i + 2)
            if (u == "KB") print int(v); else if (u == "MB") print int(v * 1024);
            else if (u == "GB") print int(v * 1048576); else if (u == "B" || u == "bytes") print int(v / 1024)
            exit
          }
        }') || fp=""
    fi
    echo "${fp:-$rss} $rss"
  fi
}

# CPU seconds the app has used so far.
cpu_seconds() {
  if [[ "$os" == Linux ]]; then
    # Fields 14 and 15 of /proc/PID/stat (after the parenthesised command name).
    awk -v hz="$clk_tck" '{ sub(/^.*\) /, ""); printf "%.2f\n", ($12 + $13) / hz }' \
      "/proc/$app_pid/stat" 2> /dev/null || echo 0
  else
    # [[dd-]hh:]mm:ss.ss
    ps -o time= -p "$app_pid" 2> /dev/null | awk '{
      t = $1; d = 0
      if (index(t, "-")) { split(t, x, "-"); d = x[1]; t = x[2] }
      n = split(t, a, ":"); s = 0
      for (i = 1; i <= n; i++) s = s * 60 + a[i]
      printf "%.2f\n", s + d * 86400 }' || echo 0
  fi
}

now_seconds() {
  # Seconds with a fraction where the platform has it.
  if date +%s.%N 2> /dev/null | grep -qv N; then date +%s.%N; else date +%s; fi
}

fail=0
results=()

# measure NAME SAMPLES BUDGET_MB: samples once a second, prints one result line.
measure() {
  local name=$1 n=$2 budget=$3
  local cpu0 t0 i m priv rss peak=0 last_priv=0 last_rss=0
  cpu0=$(cpu_seconds)
  t0=$(now_seconds)
  for ((i = 0; i < n; i++)); do
    m=$(mem_kib)
    if [[ -z "$m" ]]; then
      echo "measure-ram: the app exited during $name" >&2
      exit 1
    fi
    read -r priv rss <<< "$m"
    last_priv=$priv
    last_rss=$rss
    if ((priv > peak)); then peak=$priv; fi
    sleep 1
  done
  local cpu1 t1 line over=""
  cpu1=$(cpu_seconds)
  t1=$(now_seconds)
  if ((check_budget)) && ((peak > budget * 1024)); then
    over="  OVER the ${budget} MB budget"
    fail=1
  fi
  line=$(awk -v l="$label/$name" -v p="$last_priv" -v k="$peak" -v r="$last_rss" \
    -v c0="$cpu0" -v c1="$cpu1" -v t0="$t0" -v t1="$t1" -v o="$over" 'BEGIN {
      dt = t1 - t0; if (dt <= 0) dt = 1
      printf "%-28s private %7.1f (peak %7.1f)  rss %7.1f  cpu %5.2f%%%s",
        l, p / 1024, k / 1024, r / 1024, 100 * (c1 - c0) / dt, o }')
  echo "$line"
  results+=("$line")
}

# Waits up to $1 seconds for the app's endpoint to accept demos.
wait_for_endpoint() {
  local deadline=$((SECONDS + $1))
  while ((SECONDS < deadline)); do
    if [[ -S "$GLASSBOX_SOCKET" ]]; then return 0; fi
    if ! kill -0 "$app_pid" 2> /dev/null; then
      echo "measure-ram: the app exited at start" >&2
      exit 1
    fi
    sleep 0.5
  done
  echo "measure-ram: the app's endpoint did not appear within $1 s" >&2
  exit 1
}

# Plays one demo against the app (never starts another app).
play_demo() {
  "$cli_exe" demo --scenario "$1" --speed "$speed" --no-launch > "$work/demo-$1.log" 2>&1
}

start_app() {
  # The app's own arguments, as positional parameters ("$@" also works on macOS' bash 3.2 when
  # there are none, unlike an empty array under `set -u`).
  set --
  if [[ -n "${app_args//[[:space:]]/}" ]]; then
    local -a args
    read -r -a args <<< "$app_args"
    set -- "${args[@]}"
  fi
  # GLASSBOX_MEASURE_POPOUTS: chats the app pops out as they appear (memory with several
  # windows); it reads it from its environment.
  if [[ "$os" == Linux && -z "${DBUS_SESSION_BUS_ADDRESS:-}" ]] && command -v dbus-run-session > /dev/null; then
    # The tray and notifications talk D-Bus; give the app a session bus of its own.
    GLASSBOX_MEASURE_POPOUTS="$popouts" dbus-run-session -- "$app_exe" "$@" \
      > "$work/app.log" 2>&1 &
    local wrapper=$!
    # The app is the wrapper's child.
    for _ in $(seq 50); do
      app_pid=$(pgrep -P "$wrapper" -x glassbox-app || true)
      [[ -n "$app_pid" ]] && break
      sleep 0.1
    done
    if [[ -z "$app_pid" ]]; then
      echo "measure-ram: glassbox-app did not start under dbus-run-session" >&2
      cat "$work/app.log" >&2 || true
      exit 1
    fi
  else
    GLASSBOX_MEASURE_POPOUTS="$popouts" "$app_exe" "$@" > "$work/app.log" 2>&1 &
    app_pid=$!
  fi
}

start_app
echo "launched glassbox-app pid $app_pid on $os (${app_args:-default args}, $popouts pop-outs)," \
  "endpoint $GLASSBOX_SOCKET"
if [[ "$os" == Linux ]]; then
  echo "display: ${WAYLAND_DISPLAY:+wayland $WAYLAND_DISPLAY }${DISPLAY:+x11 $DISPLAY}" \
    "${GLASSBOX_MEASURE_UNDER_XVFB:+(xvfb-run)}"
fi
wait_for_endpoint 30
sleep "$idle_wait"
measure idle "$samples" "$idle_budget"

if [[ "$os" == Linux ]]; then
  # Which graphics drivers the process mapped (Vulkan ICDs, Mesa, NVIDIA).
  drivers=$(awk '{print $6}' "/proc/$app_pid/maps" 2> /dev/null \
    | grep -E 'libvulkan|vulkan_|lvp|radeon|intel|nvidia|libGL|libEGL|dri' \
    | xargs -r -n1 basename | sort -u | tr '\n' ' ' || true)
  echo "graphics libraries: ${drivers:-none found}"
else
  echo "graphics: Metal (macOS default)"
  if ! command -v footprint > /dev/null; then
    echo "note: footprint not found; the private column shows RSS"
  fi
fi

demo_count=0
for d in $demos; do
  demo_count=$((demo_count + 1))
  if ((quiet)); then
    play_demo "$d" || echo "demo $d: failed ($(tr -s '[:space:]' ' ' < "$work/demo-$d.log"))"
    continue
  fi
  play_demo "$d" &
  demo_pid=$!
  measure "during-$d" "$samples" "$active_budget"
  code=0
  wait "$demo_pid" || code=$?
  echo "demo $d: exit $code $(tr -s '[:space:]' ' ' < "$work/demo-$d.log")"
  sleep 10
  measure "after-$d" 10 "$active_budget"
done
if ((quiet)); then
  sleep 10
  measure "after-$demo_count-demos" 10 "$active_budget"
fi

echo
echo "summary ($label, budgets: idle ${idle_budget} MB, active ${active_budget} MB," \
  "$( ((check_budget)) && echo checked || echo not checked)):"
printf '  %s\n' "${results[@]}"
if ((fail)); then
  echo "measure-ram: over budget" >&2
  exit 1
fi
