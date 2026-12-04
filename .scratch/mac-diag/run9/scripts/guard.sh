#!/bin/zsh
# Stop the series and Android when host free memory drops below 15 percent.
while pgrep -f "series.sh" >/dev/null; do
  l=$(sysctl -n kern.memorystatus_level)
  if (( l < 15 )); then
    echo "$(date -u +%FT%T) guard: memorystatus_level=$l, stopping" >> guard.log
    pkill -f series.sh; /Applications/DSA.app/Contents/MacOS/dsa stop >> guard.log 2>&1
    osascript -e 'display notification "Mac 메모리 부족, 시험 중지" with title "DSA MAC" sound name "Glass"'
    exit 0
  fi
  sleep 10
done
