#!/usr/bin/env bash
# setup.sh FIXTURES SCRATCH PORT_SNOW PORT_DEAD — install the provider
# fixture estate: $AO_HOME's connections and catalogue, hlth.yaml, the
# secrets under SCRATCH/secrets (0600), the placeholders filled.
set -euo pipefail
fx=$1 scratch=$2 snow=$3 dead=$4
mkdir -p "$AO_HOME/config/hlth" "$scratch/secrets"
cp -r "$fx/providers/home/." "$AO_HOME/"
printf 'snow-pw' > "$scratch/secrets/snow.pw"; printf 'wrong' > "$scratch/secrets/wrong.pw"
printf 'graf-tok' > "$scratch/secrets/grafana.token"; printf 'veeam-pw' > "$scratch/secrets/veeam.pw"
chmod 600 "$scratch"/secrets/*
sed -e "s#HOME/#$AO_HOME/#; s#FIXTURES/#$fx/#" "$fx/providers/hlth.yaml" > "$AO_HOME/config/hlth/hlth.yaml"
find "$AO_HOME/config" -name '*.yaml' -path '*connections*' -exec sed -i -e "s#PORT_SNOW#$snow#; s#PORT_DEAD#$dead#; s#SCRATCH/#$scratch/#" {} +
