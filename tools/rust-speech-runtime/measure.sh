#!/bin/zsh
set -eu
if [[ ${1:-} != --locked ]]; then
  exec /usr/bin/lockf -k /Volumes/1tb-drive/developer/oss/.crew-gpu.lock "$0" --locked "$@"
fi
shift
load=$(sysctl -n vm.loadavg | awk '{print $2}')
if (( load >= 4.0 )); then
  print 'HOST_BUSY'
  exit 75
fi
print "START_LOAD=$load"
exec /Volumes/1tb-drive/developer/oss/.crew-target/release/voicetypr-speech-spike "$@"
