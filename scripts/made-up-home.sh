#!/usr/bin/env bash
# Makes up home networks out of network namespaces, each with a real router program (miniupnpd), a provider and an
# internet of one machine. Tries router.rs in them, and then the real program with outside access. Nothing is
# connected to the real network. Every case has a home of its own, so they run side by side.
# Needs Linux, sudo, nft, jq, openssl, curl, python3 and miniupnpd, or its path in MINIUPNPD.
#
#   home  --\
#             router -- provider -- outside (a visitor, 1.1.1.1 and the DNS host: stand-ins.py)
#   phone --/
#
# With names of cases it runs only those: scripts/made-up-home.sh own_address by_hand
set -euo pipefail
cd "$(dirname "$0")/.."
miniupnpd=$(command -v "${MINIUPNPD:-miniupnpd}") || { echo "miniupnpd isn't here" >&2; exit 1; }
cargo build --locked
rustfin=$PWD/target/debug/rustfin
tests=$(cargo test --locked --no-run --bin rustfin --message-format=json | jq -r 'select(.profile.test).executable')
stand_ins=$PWD/scripts/stand-ins.py odd_router=$PWD/scripts/odd-router.py

names="home phone router provider outside"
name=tv.example.com second=tv-home.example.com token=good-token password="seven green lamps by the harbour"

# at <who> <command>: runs it there, as root.
at() {
  local where=$1
  shift
  sudo ip netns exec "rf-$number-$where" "$@"
}

# Waits up to a minute, far more than any of it takes.
until_true() {
  for _ in $(seq 300); do
    # The 0 is needed: at the end of a case that failed, `return` alone would give that failure.
    if "$@" >/dev/null 2>&1; then return 0; fi
    sleep 0.2
  done
  fail "never came true: $*"
}

fail() {
  trap - ERR
  echo "FAILED: $*"
  for file in answer router.log shown log; do
    if [ -s "$folder/$file" ]; then
      echo "-- $file"
      tail -n 25 "$folder/$file"
      echo
    fi
  done
  exit 1
}

# link <who> <name of its card> <who> <name of its card>
link() {
  sudo ip link add "$2" netns "rf-$number-$1" type veth peer name "$4" netns "rf-$number-$3"
  at "$1" ip link set "$2" up
  at "$3" ip link set "$4" up
}

# home_starts <the router's outside address> <ipv6: yes or no>
#
# The program and miniupnpd both check that an address is public, and miniupnpd counts those for documentation as
# not public. So the ones outside are real ones of someone else, which is no harm here: nothing gets out.
# 9.0.77.0/24 lies between the router and the provider when the home has an address of its own. In all other
# cases the provider (or a second router, which does the same) puts its own address, 9.0.88.2, on everything.
home_starts() {
  local wan=$1 net=${1%.*} who last
  for who in $names; do
    sudo ip netns add "rf-$number-$who"
    # Otherwise a new IPv6 address can't be used for a second or two.
    at "$who" sysctl -qw net.ipv6.conf.default.accept_dad=0
    at "$who" ip link set lo up
  done
  for who in router provider; do
    at "$who" sysctl -qw net.ipv4.ip_forward=1 net.ipv6.conf.all.forwarding=1
  done

  at router ip link add lan type bridge
  at router ip link set lan up
  at router ip addr add 10.77.0.1/24 dev lan
  last=2
  for who in home phone; do
    link "$who" eth0 router "$who"
    at router ip link set "$who" master lan
    at "$who" ip addr add 10.77.0.$last/24 dev eth0
    at "$who" ip route add default via 10.77.0.1
    last=$((last + 1))
  done
  link router wan provider home
  at router ip addr add "$wan/24" dev wan
  at provider ip addr add "$net.1/24" dev home
  at router ip route add default via "$net.1"
  link provider internet outside provider
  at provider ip addr add 9.0.88.2/24 dev internet
  at outside ip addr add 9.0.88.1/24 dev provider
  at outside ip addr add 1.1.1.1/32 dev lo
  at provider ip route add default via 9.0.88.1

  if [ "$2" = yes ]; then
    at router ip addr add fe80::1/64 dev lan
    at router ip addr add 2001:db8:77:1::1/64 dev lan
    last=2
    for who in home phone; do
      at "$who" ip addr add 2001:db8:77:1::$last/64 dev eth0
      at "$who" ip route add default via fe80::1 dev eth0
      last=$((last + 1))
    done
    at router ip addr add 2001:db8:77::2/64 dev wan
    at provider ip addr add 2001:db8:77::1/64 dev home
    at router ip route add default via 2001:db8:77::1
    at provider ip route add 2001:db8:77:1::/64 via 2001:db8:77::2
    at provider ip addr add 2001:db8:88::2/64 dev internet
    at outside ip addr add 2001:db8:88::1/64 dev provider
    at outside ip route add default via 2001:db8:88::2
  fi

  # Lets everything out, and in only what miniupnpd allows.
  at router nft -f - <<'RULES'
table inet filter {
  chain miniupnpd { }
  chain prerouting_miniupnpd { }
  chain postrouting_miniupnpd { }
  chain input { type filter hook input priority 0; }
  chain forward {
    type filter hook forward priority 0; policy drop;
    ct state established,related accept
    iifname "lan" accept
    jump miniupnpd
  }
  chain prerouting { type nat hook prerouting priority -100; jump prerouting_miniupnpd; }
  chain postrouting {
    type nat hook postrouting priority 100;
    jump postrouting_miniupnpd
    oifname "wan" meta nfproto ipv4 masquerade
  }
}
RULES
  if [ "$net" = 9.0.77 ]; then
    at outside ip route add 9.0.77.0/24 via 9.0.88.2
  else
    provider_shares
  fi

  at outside python3 "$stand_ins" "$folder" $token example.com >"$folder/stand-ins.log" 2>&1 &
  until_true at home curl -sf --cacert "$folder/ca.pem" https://1.1.1.1/cdn-cgi/trace
}

# From now on the provider puts its own address on everything.
provider_shares() {
  at provider nft -f - <<'RULES'
table ip nat {
  chain postrouting { type nat hook postrouting priority 100; oifname "internet" masquerade; }
}
RULES
}

# With a page in place of the server, for router.rs alone.
home_with_a_page_starts() {
  home_starts "$@"
  mkdir "$folder/page"
  printf 'the server at home' >"$folder/page/index.html"
  at home python3 -m http.server 8421 --bind :: --directory "$folder/page" >/dev/null 2>&1 &
  until_true at home curl -sf http://127.0.0.1:8421/
}

# Ends every program in it, and takes it away.
home_ends() {
  local who
  for who in $names; do
    if [ -e "/run/netns/rf-$number-$who" ]; then programs_end "$who"; fi
  done
  for who in $names; do
    if [ -e "/run/netns/rf-$number-$who" ]; then sudo ip netns del "rf-$number-$who"; fi
  done
}

programs() { sudo ip netns pids "rf-$number-$1"; }
nobody_at() { [ -z "$(programs "$1")" ]; }

programs_end() {
  # One can end by itself in between.
  programs "$1" | xargs -r sudo kill 2>/dev/null || true
  until_true nobody_at "$1"
}

# router_starts <UPnP: yes or no> <PCP and NAT-PMP: yes or no> [another setting of miniupnpd]
router_starts() {
  router_on="$*"
  cat >"$folder/router.conf" <<SETTINGS
ext_ifname=wan
listening_ip=lan
uuid=00000000-0000-4000-8000-000000000001
enable_upnp=$1
enable_pcp_pmp=$2
${3:-}
SETTINGS
  at router "$miniupnpd" -d -f "$folder/router.conf" -P "$folder/router.pid" >"$folder/router.log" 2>&1 &
  at router nft flush chain inet filter input
  # Off, miniupnpd still answers PCP over IPv6.
  [ "$2" = yes ] || at router nft add rule inet filter input udp dport 5351 reject
  [ "$1" = no ] || until_true listens router 1900
  [ "$2" = no ] || until_true listens router 5351
}

# No `grep -q` behind a pipe here: it stops reading at the first find, and then the program before it fails.
listens() { [[ $(at "$1" ss -Huln) == *":$2 "* ]]; }

# router_restarts [what router_starts takes]: switched off and on, it forgets what it opened.
router_restarts() {
  local chain
  programs_end router
  for chain in miniupnpd prerouting_miniupnpd postrouting_miniupnpd; do
    at router nft flush chain inet filter "$chain"
  done
  if [ $# = 0 ]; then set -- $router_on; fi
  router_starts "$@"
}

# step <who> <what> <what jq has to find true in the answer>
step() {
  # A proxy that isn't there: the server must not use one to learn its own address.
  at "$1" sudo -u "$(id -un)" env MADE_UP_HOME="$folder" STEP="$2" HTTPS_PROXY=http://127.0.0.1:9 \
    SSL_CERT_FILE="$folder/ca.pem" \
    "$tests" --exact --ignored router::tests::made_up_home >"$folder/test.log" 2>&1 ||
    { cat "$folder/test.log" >&2; fail "$2"; }
  jq -e "$3" "$folder/answer" >/dev/null || fail "$2: not $3"
}

# visit <reached or not> <address>: from outside.
visit() {
  if [ "$(at outside curl -gs -m 3 "http://$2:8421/" || true)" = "the server at home" ]; then found=reached; else found=not; fi
  [ "$found" = "$1" ] || fail "a visit to $2 from outside: $found"
}

# opens <ipv4, ipv6 or nat_pmp> <how, as jq sees it> <address>: opens it, renews it, and closes it.
opens() {
  visit not "$3"
  step home "open $1" ".opened | (.way | $2) and .ends_at"
  visit reached "$3"
  step home renew "$again"
  visit reached "$3"
  closes "$1" "$3"
}

# closes <ipv4, ipv6 or nat_pmp> <address>
closes() {
  step home close "true"
  if jq -e ".[0].refusal" "$folder/answer" >/dev/null; then
    # miniupnpd 2.3.4 with PCP over IPv6: see router.rs. Then it has to say that, and when it ends.
    [ "$1" = ipv6 ] || fail "close"
    jq -e '.[0] | .way.pcp and .refusal.said and .lasts <= 120' "$folder/answer" >/dev/null || fail "close"
    echo "   this miniupnpd doesn't close it at once: $(jq -c ".[0].refusal" "$folder/answer")"
    visit reached "$2"
    # Another try must not make it last longer.
    sleep 3
    step home close '.[0] | .refusal.said and .lasts <= 117'
  else
    visit not "$2"
  fi
}

# Whether the router has the port open for anyone.
is_open() { [[ $(at router nft list ruleset) == *8421* ]]; }

ipv4=9.0.77.2 home_address=10.77.0.2 ipv6="[2001:db8:77:1::2]"
own='.address == "9.0.77.2" and .sharing == "own"'
shared='.address == "9.0.88.2" and .sharing == "shared"'
not_known='.address == null and .sharing == "not_known"'
refused='.opened == null and (.refusals | length) == '
again='.[0] | .refusal == null and .lasts > 3000 and .lasts <= 3600'

# The internet can't tell this home its address any more.
trace_ends() { at outside ip addr del 1.1.1.1/32 dev lo; }

# with_own_address <ipv6: yes or no>
with_own_address() {
  echo "== an address of its own, IPv6: $1"
  home_with_a_page_starts $ipv4 "$1"
  router_starts yes yes
  step home look "$own"
  opens ipv4 '. == "upnp"' $ipv4
  opens nat_pmp '. == "nat_pmp"' $ipv4
  if [ "$1" = yes ]; then opens ipv6 .pcp "$ipv6"; else step home home ".ipv6 == null"; fi
  trace_ends
  step home look "$own"
}

# with_shared_address <what is in front of the router> <the router's outside address>
with_shared_address() {
  echo "== $1"
  home_with_a_page_starts "$2" yes
  router_starts yes yes
  step home look "$shared"
  step home "open ipv4" "$refused 3 and .maybe_open == 0"
  opens ipv6 .pcp "$ipv6"
}

with_a_wrong_name() {
  echo "== a router that names an address it doesn't have"
  home_with_a_page_starts $ipv4 no
  router_starts yes yes ext_ip=9.0.55.5
  step home look '.address == "9.0.77.2" and .sharing == "shared"'
  trace_ends
  step home look '.address == "9.0.55.5" and .sharing == "shared"'
}

with_a_vpn() {
  echo "== a VPN on this machine takes what goes to the internet"
  home_with_a_page_starts $ipv4 no
  link home tunnel outside tunnel
  at home ip addr add 9.0.99.9/24 dev tunnel
  at outside ip addr add 9.0.99.1/24 dev tunnel
  at home ip route add default via 9.0.99.1 table 99
  at home ip rule add table 99 priority 20
  at home ip rule add table main suppress_prefixlength 0 priority 10
  step home look "$not_known"
  router_starts yes yes
  step home look '.address == "9.0.77.2" and .sharing == "not_known"'
}

with_a_new_address() {
  echo "== this machine gets another address, and another device the old one"
  home_with_a_page_starts $ipv4 no
  router_starts yes yes
  for kind in ipv4 nat_pmp; do
    step home "open $kind" .opened
    at home ip addr flush dev eth0
    at phone ip addr add 10.77.0.2/24 dev eth0
    at home ip addr add 10.77.0.9/24 dev eth0
    at home ip route add default via 10.77.0.1
    for what in renew close; do
      step home $what '.[0] | (.refusal.said | test("sends from 10.77.0.9")) and .lasts > 3000'
    done
    is_open || fail "the router closed it"
    at phone ip addr del 10.77.0.2/24 dev eth0
    at home ip addr flush dev eth0
    at home ip addr add 10.77.0.2/24 dev eth0
    at home ip route add default via 10.77.0.1
    until_true at home ping -c 1 -W 1 10.77.0.1
    step home close '.[0].refusal == null'
    if is_open; then fail "the router kept it open"; fi
  done
}

with_ports_that_answer() {
  echo "== the owner opened the port on the router"
  home_with_a_page_starts $ipv4 no
  at router nft add rule inet filter prerouting ip daddr $ipv4 tcp dport 8421 dnat ip to 10.77.0.2
  at router nft insert rule inet filter forward tcp dport 8421 accept
  visit reached $ipv4
  step home look "$own"
  echo "== a router that takes connections on every port"
  at router python3 -m http.server 8080 >/dev/null 2>&1 &
  at router nft add rule inet filter prerouting ip daddr $ipv4 tcp dport 49152-65535 redirect to :8080
  until_true at home curl -s http://$ipv4:50000/
  step home look "$own"
}

with_lost_answers() {
  echo "== a router whose answers get lost"
  home_with_a_page_starts $ipv4 yes
  router_starts no yes
  while read -r kind address asked <&3; do
    at router nft add chain inet filter lost '{ type filter hook output priority 0; }'
    at router nft add rule inet filter lost udp sport 5351 drop
    step home "open $kind" ".opened == null and .maybe_open == $asked"
    visit reached "$address"
    step home close "length == $asked and all(.refusal.said == null and .lasts > 3000)"
    at router nft delete chain inet filter lost
    if [ "$kind" = ipv6 ]; then
      closes ipv6 "$address"
    else
      # Both mean the same opening here, and miniupnpd refuses to close it over PCP once it is gone.
      step home close "any(.refusal == null)"
      visit not "$address"
      if is_open; then fail "the router kept it open"; fi
    fi
  done 3<<LIST
ipv4 $ipv4 2
ipv6 $ipv6 1
LIST
}

without_upnp() {
  echo "== a router with PCP and without UPnP, and another device that says it is a router"
  home_with_a_page_starts $ipv4 yes
  # It offers to open ports too, on an outside of its own.
  at phone ip link add outside type dummy
  at phone ip link set outside up
  at phone ip addr add 9.0.55.5/32 dev outside
  cat >"$folder/phone.conf" <<'SETTINGS'
ext_ifname=outside
listening_ip=eth0
uuid=00000000-0000-4000-8000-000000000002
SETTINGS
  at phone "$miniupnpd" -d -f "$folder/phone.conf" -P "$folder/phone.pid" >"$folder/phone.log" 2>&1 &
  until_true listens phone 1900
  router_starts no yes
  step home look "$own"
  opens ipv4 .pcp $ipv4
  router_restarts yes yes
  step home look "$own"
  opens ipv4 '. == "upnp"' $ipv4
}

without_pcp() {
  echo "== a router with UPnP and without PCP"
  home_with_a_page_starts $ipv4 yes
  router_starts yes no
  step home look "$own"
  opens ipv4 '. == "upnp"' $ipv4
  opens ipv6 .upnp_pinhole "$ipv6"
  # What is saved when the answer with the router's number got lost.
  step home "open ipv6" .opened
  jq -c '.[0].way.upnp_pinhole = null' "$folder/openings" >"$folder/without"
  cat "$folder/without" >"$folder/openings"
  visit reached "$ipv6"
  step home close '.[0].refusal == null'
  visit not "$ipv6"
}

with_everything_off() {
  echo "== a router that opens nothing"
  home_with_a_page_starts $ipv4 yes
  step home look "$own"
  step home "open ipv4" "$refused 3 and .maybe_open == 0"
  step home "open ipv6" "$refused 2"
  echo "== a router that is silent"
  at router nft add rule inet filter input meta l4proto '{ tcp, udp }' drop
  step home look '.address == "9.0.77.2" and .sharing == "not_known"'
  step home "open ipv4" "$refused 3 and all(.refusals[]; .said == null)"
  step home "open ipv6" "$refused 2 and all(.refusals[]; .said == null)"
  visit not $ipv4
}

with_a_restart() {
  local upnp=$1 pcp=$2 kind=$3 way=$4 address=$5
  echo "== a router that restarts and forgets: $kind, UPnP: $upnp, PCP: $pcp"
  home_with_a_page_starts $ipv4 yes
  router_starts "$upnp" "$pcp"
  step home "open $kind" ".opened.way | $way"
  visit reached "$address"
  router_restarts
  visit not "$address"
  step home renew "$again"
  visit reached "$address"
  router_restarts
  # It may refuse to close what it doesn't have. Trying must not open it.
  for _ in 1 2; do
    step home close "true"
    visit not "$address"
    if is_open; then fail "closing opened the port"; fi
  done
}

with_the_port_taken() {
  echo "== another device has the port"
  home_with_a_page_starts $ipv4 yes
  router_starts yes yes
  step phone "open ipv4" '.opened.way == "upnp"'
  mappings=$(at router nft list chain inet filter prerouting_miniupnpd)
  step home "open ipv4" "$refused 3 and (.refusals[1:] | all(.said | test(\"in place of 8421, so we closed that again\")))"
  [ "$mappings" = "$(at router nft list chain inet filter prerouting_miniupnpd)" ] || fail "the router kept another port open"

  echo "   and what it opened in place of that can't be closed at once"
  at router nft add chain inet filter lost '{ type filter hook input priority -1; }'
  # Without a time, PCP and NAT-PMP mean: close it.
  at router nft add rule inet filter lost udp dport 5351 @th,64,8 2 @th,96,32 0 drop
  at router nft add rule inet filter lost udp dport 5351 @th,64,8 0 @th,128,32 0 drop
  step home "open ipv4" "$refused 3 and .maybe_open == 2"
  at router nft delete chain inet filter lost
  step home close 'any(.refusal == null)'
  [ "$mappings" = "$(at router nft list chain inet filter prerouting_miniupnpd)" ] || fail "nobody knows about the other port"

  echo "   and has it since the router forgot ours"
  router_restarts
  step home "open ipv4" '.opened.way == "upnp"'
  mv "$folder/openings" "$folder/ours"
  router_restarts
  step phone "open ipv4" '.opened.way == "upnp"'
  mv "$folder/ours" "$folder/openings"
  step home close '.[0].refusal == null'
  is_open || fail "it closed the port of the other device"
}

# From here on the real program is in it, as `rustfin`.

# inside <who> <command>: runs it there as this user, with the DNS of the stand-ins. With `container` set, the
# machine looks like a container on a network of its own.
inside() {
  local where=$1
  shift
  at "$where" unshare --mount bash -c '
    folder=$1 user=$2 group=$3 container=$4
    shift 4
    resolv=$(realpath /etc/resolv.conf)
    if [ -n "$container" ]; then
      mount -t tmpfs none /run
      touch /run/.containerenv
      mkdir -p "$(dirname "$resolv")"
      touch "$resolv"
    fi
    mount --bind "$folder/hosts" "$(realpath /etc/hosts)"
    mount --bind "$folder/resolv.conf" "$resolv"
    mount --bind "$folder/nsswitch.conf" "$(realpath /etc/nsswitch.conf)"
    exec setpriv --reuid "$user" --regid "$group" --clear-groups --no-new-privs "$@"
  ' bash "$folder" "$(id -u)" "$(id -g)" "${container:-}" "$@"
}

# rustfin <command>. `outside` has the mode, and `more` other settings.
rustfin() {
  # A proxy that isn't there: it must not be used to learn the address.
  inside home env HOME="$folder" SSL_CERT_FILE="$folder/ca.pem" RUSTFIN_UPDATES__CHECK=false RUSTFIN_LOG__LEVEL=debug \
    RUSTFIN_FOLDERS__CONFIG="$folder/config" RUSTFIN_FOLDERS__CACHE="$folder/cache" \
    RUSTFIN_FOLDERS__TRANSCODE="$folder/transcode" RUSTFIN_HTTPS__NAME=$name \
    RUSTFIN_HTTPS__CERTIFICATE="$folder/own.pem" RUSTFIN_HTTPS__KEY="$folder/own.key" \
    RUSTFIN_HTTPS__OUTSIDE_ACCESS="$outside" ${more:-} "$rustfin" "$@"
}

# starts <mode> [other settings, as variables]
starts() {
  outside=$1 more=${2:-}
  rustfin serve >>"$folder/console" 2>>"$folder/log" &
  server=$!
  until_true at home curl -fsS "http://$home_address:8420/health"
}

program_id() {
  local id
  for id in $(programs home); do
    if [ "$(cat "/proc/$id/comm" 2>/dev/null)" = rustfin ]; then echo "$id"; fi
  done
}

# asks_check <who> <address of this server> <secret> [more for curl]: opens the link of an outside check there.
asks_check() {
  local who=$1 address=$2 secret=$3
  shift 3
  at "$who" curl -gsS -m 10 --cacert "$folder/ca.pem" --resolve "$name:8421:$address" \
    "https://$name:8421/v1/outside-access/check/answer" --json "{\"secret\": \"$secret\"}" "$@" |
    jq -r '.from // .error'
}
new_check() { v1 POST outside-access/check | jq -r '.address | split("#")[1]'; }
# sees <what> <what asks_check takes>
sees() {
  local expected=$1 seen
  shift
  seen=$(asks_check "$@")
  [ "$seen" = "$expected" ] || fail "outside check from $1: $seen, not $expected"
}

# As Docker stops it: after 10 seconds it would be killed.
stops() {
  local id
  id=$(program_id)
  kill "$id"
  timeout 10 tail --pid "$id" -f /dev/null || fail "it did not stop in 10 seconds"
  wait "$server" || fail "it did not stop cleanly"
}

is_killed() {
  kill -9 "$(program_id)"
  wait "$server" 2>/dev/null || true
}

v1() { at home curl -fsS -X "$1" "http://$home_address:8420/v1/$2" -H "Authorization: Bearer $admin" ${3:+--json "$3"}; }
makes_admin() {
  echo "$password" | rustfin recover-admin alex >/dev/null
  signs_in
}
signs_in() {
  admin=$(at home curl -fsS "http://$home_address:8420/v1/tokens" --json "{\"name\": \"alex\", \"password\": \"$password\"}" | jq -r .token)
}

# shows <what jq has to find true in GET /v1/outside-access>
shows() { v1 GET outside-access >"$folder/shown" && jq -e "$1" "$folder/shown"; }
is_so() { shows "$1" >/dev/null || fail "outside access: not $1"; }
warns() { [ "$(v1 GET warnings | jq -r '[.[] | select(.kind != "backups_on_same_disk") | .problem // .kind] | join(" ")')" = "$1" ]; }

starts_job() { v1 POST "jobs/$(jq -rn --arg job "$1" '$job | @uri')/start"; }
has_ended() { v1 GET jobs | jq -e --arg job "$1" 'any(.name == $job and (.is_running | not))'; }
# Runs the job now, after a run that is under way already.
looks_again() {
  until_true starts_job "look after outside access"
  until_true has_ended "look after outside access"
}

# records <kind> <name>: what the DNS host has, as anyone sees it.
records() {
  at outside curl -fsS --cacert "$folder/ca.pem" "https://1.1.1.1/dns-query?type=$1&name=$2" | jq -r '[.Answer // [] | .[].data] | join(" ")'
}
leads_to() { [ "$(records "$1" "$2")" = "$3" ]; }

# comes_in <who> <name> <over 4 or 6>: over HTTPS, by the name.
comes_in() { inside "$1" curl "-$3" -fsS -m 3 --cacert "$folder/ca.pem" "https://$2:8421/health"; }
gets_in() { until_true comes_in "$@"; }
stays_out() { if comes_in "$@" >/dev/null 2>&1; then fail "$1 gets in at $2 over IPv$3"; fi; }

# What the program has in its file.
in_file() { jq -e "$1" "$folder/config/outside-access.json" >/dev/null; }

# A new server, with a token for the DNS host.
program_home_starts() {
  home_starts "$@"
  printf '%s\n' "127.0.0.1 localhost" "1.1.1.1 api.cloudflare.com" >"$folder/hosts"
  echo "nameserver 1.1.1.1" >"$folder/resolv.conf"
  echo "hosts: files dns" >"$folder/nsswitch.conf"
  mkdir -m 700 "$folder/config" "$folder/config/secrets"
  gives_token "$token"
}
gives_token() { (umask 077; printf '%s\ncloudflare\n' "$1" >"$folder/config/secrets/dns-token"); }

is_closed() { ! is_open; }

waits_for_everything() {
  echo "== nothing is opened before it may be"
  program_home_starts $ipv4 no
  router_starts yes yes
  gives_token wrong-token
  mv "$folder/own.pem" "$folder/later.pem"
  starts on
  until_true in_file '.problem == "setup_not_finished"'
  if is_open; then fail "it is open before setup"; fi
  makes_admin
  looks_again
  is_so '.problem.problem == "https_not_working" and .open == null'
  if is_open; then fail "it is open without a certificate"; fi
  mv "$folder/later.pem" "$folder/own.pem"
  until_true starts_job "renew the certificate"
  until_true serves
  looks_again
  is_so '.problem.problem == "https_not_working" and .open == null'
  if is_open; then fail "it is open while the DNS host refuses the token"; fi
  warns dns_token_refused || fail "it warns: $(v1 GET warnings)"
  v1 PUT https/dns-token "{\"token\": \"$token\"}"
  until_true leads_to A $name $home_address
  looks_again
  is_so '.problem == null and .open.over == "ipv4"'
  gets_in outside $name 4
}
serves() { v1 GET https | jq -e '.certificate != null'; }

# own_address <IPv6: yes or no>
own_address() {
  echo "== the program in a home with an address of its own, IPv6: $1"
  program_home_starts $ipv4 "$1"
  router_starts yes yes
  starts on
  makes_admin
  looks_again
  is_so '.open.over == "ipv4" and .open.asked == "upnp" and .open.ends_at > .looked_at and .sharing == "own"'
  is_so '.problem == null and .answers == [] and .may_be_open == false'
  is_so ".address == \"https://$name:8421\" and .second_address == \"https://$second:8421\""
  until_true leads_to A $name 9.0.77.2
  until_true leads_to A $second $home_address
  leads_to AAAA $name "" || fail "there is an AAAA record"
  gets_in outside $name 4
  gets_in phone $second 4
  if at outside curl -s -m 3 http://9.0.77.2:8420/health; then fail "the port without HTTPS is open"; fi
  warns "" || fail "it warns: $(v1 GET warnings)"
  rustfin outside-access status >"$folder/shown"
  grep -q "The router has TCP port 8421 open over IPv4 (asked with UPnP)" "$folder/shown" || fail "status"
  looks_again
  is_so '.open.over == "ipv4"'

  echo "   the outside check"
  secret=$(new_check)
  sees home phone $home_address "$secret"
  # A router that leads devices at home back in, and shows them with its own outside address.
  at router nft -f - <<'RULES'
table inet back {
  chain in { type nat hook prerouting priority -101; iifname "lan" ip daddr 9.0.77.2 tcp dport 8421 dnat ip to 10.77.0.2; }
  chain out { type nat hook postrouting priority 99; iifname "lan" ip daddr 10.77.0.2 tcp dport 8421 snat ip to 9.0.77.2; }
}
RULES
  sees home phone $ipv4 "$secret"
  at router nft delete table inet back
  if [ "$1" = yes ]; then
    sees home phone "$ipv6" "$secret"
    # A guest network of the same home.
    at phone ip addr add 2001:db8:77:2::3/64 dev eth0
    at router ip route add 2001:db8:77:2::/64 dev lan
    sees not_sure phone "$ipv6" "$secret" --interface 2001:db8:77:2::3
  fi
  sees outside outside $ipv4 "$secret"
  sees link_ended outside $ipv4 "$secret"
  rustfin outside-access check >"$folder/checked" &
  checking=$!
  until_true grep -q "outside-check#" "$folder/checked"
  sees outside outside $ipv4 "$(sed -n 's/.*outside-check#//p' "$folder/checked")"
  wait $checking || fail "the command doesn't know that the check passed"
  grep -q "It works.*over IPv4" "$folder/checked" || fail "the command says: $(cat "$folder/checked")"
  [ "$(stat -c %a "$folder/config/outside-access.json")" = 600 ] || fail "others can read the file"

  echo "   a stop closes it, and a restart doesn't send the name home and back"
  stops
  if is_open; then fail "the port is open after a stop"; fi
  stays_out outside $name 4
  in_file '.held == []' || fail "the file"
  rustfin outside-access status >"$folder/shown"
  grep -q "The server isn't running" "$folder/shown" || fail "status"
  if grep -q "has TCP port" "$folder/shown"; then fail "status says that it is open"; fi
  # Every question about the records after this is in the log.
  : >"$folder/stand-ins.log"
  starts on
  signs_in
  until_true shows '.open.over == "ipv4"'
  gets_in outside $name 4
  if grep -q '"POST\|"DELETE' "$folder/stand-ins.log"; then fail "it changed the records"; fi

  echo "   a restart through /v1, and switched off"
  v1 PATCH settings/http.home_networks '{"value": []}' >/dev/null
  v1 POST restart
  until_true at home curl -fsS "http://$home_address:8420/health"
  signs_in
  until_true shows '.open.over == "ipv4"'
  stops
  starts off
  signs_in
  until_true leads_to A $name $home_address
  until_true leads_to A $second ""
  is_so '.mode == "off" and .open == null and .address == null'
  if is_open; then fail "the port is open while it is off"; fi
  if [[ $(rustfin outside-access status) == *"another setting"* ]]; then fail "status wants another restart"; fi
}

behind_a_proxy() {
  echo "== the outside check for a server behind a reverse proxy, with outside access off"
  program_home_starts $ipv4 no
  trace_ends
  starts off "RUSTFIN_HTTP__PUBLIC_ADDRESS=https://$name:8421 RUSTFIN_HTTP__TRUSTED_PROXIES=10.77.0.3"
  makes_admin
  until_true serves
  secret=$(new_check)
  # The phone is the proxy here.
  sees not_sure phone $home_address "$secret" -H "X-Forwarded-For: 9.0.88.1"
  at outside ip addr add 1.1.1.1/32 dev lo
  sees home phone $home_address "$secret" -H "X-Forwarded-For: 9.0.77.2"
  echo "   the provider gives this home another address"
  at outside nft -f - <<'RULES'
table ip nat {
  chain input { type nat hook input priority 100; ip saddr 9.0.77.2 snat to 9.0.77.9; }
}
RULES
  sees home phone $home_address "$secret" -H "X-Forwarded-For: 9.0.77.9"
  # A connection from before the change.
  sees not_sure phone $home_address "$secret" -H "X-Forwarded-For: 9.0.77.2"
  trace_ends
  sees not_sure phone $home_address "$secret" -H "X-Forwarded-For: 9.0.88.1"
  at outside ip addr add 1.1.1.1/32 dev lo
  # This machine has no IPv6, but a phone at home can have it.
  sees not_sure phone $home_address "$secret" -H "X-Forwarded-For: 2001:db8:77:1::3"
  sees outside phone $home_address "$secret" -H "X-Forwarded-For: 9.0.88.1"
  echo "   and with a link that doesn't work it asks nobody"
  : >"$folder/stand-ins.log"
  sees link_ended phone $home_address "$secret" -H "X-Forwarded-For: 9.0.88.1"
  if grep -q trace "$folder/stand-ins.log"; then fail "it asked 1.1.1.1"; fi
  [[ $(rustfin outside-access status) == *"look at your reverse proxy"* ]] || fail "status"
}

dns_host_silent() {
  echo "== started again while the DNS host is silent"
  program_home_starts $ipv4 no
  router_starts yes yes
  starts on
  makes_admin
  looks_again
  until_true leads_to A $second $home_address
  until_true has_ended "keep the server's name right"
  stops
  if is_open; then fail "the port is open after a stop"; fi
  printf '%s\n' "127.0.0.1 localhost" "9.0.88.99 api.cloudflare.com" >"$folder/hosts"
  starts on
  signs_in
  until_true shows '.open.over == "ipv4" and .problem == null'
  gets_in outside $name 4
}

second_name_taken() {
  echo "== the owner has a record of their own at the second name"
  program_home_starts $ipv4 no
  router_starts yes yes
  at outside curl -fsS --cacert "$folder/ca.pem" --resolve api.cloudflare.com:443:1.1.1.1 \
    "https://api.cloudflare.com/client/v4/zones/zone/dns_records" -H "Authorization: Bearer $token" \
    --json "{\"name\": \"$second\", \"type\": \"A\", \"content\": \"9.0.55.5\", \"proxied\": false}" >/dev/null
  starts on
  makes_admin
  looks_again
  until_true shows '.open.over == "ipv4" and .problem.problem == "dns_not_right"'
  warns name_taken || fail "it warns: $(v1 GET warnings)"
  until_true has_ended "keep the server's name right"
  looks_again
  [[ $(rustfin outside-access status) == *"The DNS records aren't as they should be"* ]] || fail "status"

  echo "   and after a restart it opens the port again"
  stops
  starts on
  signs_in
  opens_again() { looks_again && shows '.open.over == "ipv4"'; }
  until_true opens_again
}

shared_with_ipv6() {
  echo "== the program behind a provider that shares its address, with IPv6"
  program_home_starts 100.64.77.2 yes
  router_starts yes yes
  starts on
  makes_admin
  looks_again
  is_so '.open.over == "ipv6" and .open.asked == "pcp" and .sharing == "shared" and .problem == null and .second_address == null'
  until_true leads_to AAAA $name 2001:db8:77:1::2
  leads_to A $name $home_address || fail "over IPv4 the name leads elsewhere"
  gets_in outside $name 6
  gets_in phone $name 4
  sees outside outside "$ipv6" "$(new_check)"
  rustfin outside-access status >"$folder/shown"
  grep -q "Some networks have no IPv6 yet" "$folder/shown" || fail "status"
  stops
  # miniupnpd 2.3.4 can refuse this: see router.rs.
  if is_open; then in_file '.held | length == 1 and (.[0].opening.ends_at / 1000 - now) <= 120 and .[0].counts_until <= .[0].opening.ends_at' || fail "it is open, and the file doesn't say so"; fi

  echo "   this machine gets another IPv6 address"
  starts on
  signs_in
  until_true shows '.open.over == "ipv6"'
  at home ip addr del 2001:db8:77:1::2/64 dev eth0
  at home ip addr add 2001:db8:77:1::9/64 dev eth0
  # The old one can't be renewed on the new line, so no answer must not pass for "it goes on".
  at router nft insert rule inet filter input iifname lan udp dport 5351 drop
  looks_again
  is_so '.open.over == "ipv6" and .open.asked == "upnp"'
  at router nft flush chain inet filter input
  looks_again
  until_true leads_to AAAA $name 2001:db8:77:1::9
  gets_in outside $name 6
  is_so '.open.over == "ipv6" and .problem == null'

  echo "   the server listens only on another address: closed, and the name goes home"
  is_killed
  is_open || fail "nothing was left, so this shows nothing"
  starts on RUSTFIN_HTTP__ADDRESS=0.0.0.0
  signs_in
  until_true shows '.problem.problem == "not_listening"'
  is_so '.open == null'
  until_true leads_to AAAA $name ""
  in_file 'all(.held[]; .counts_until == null)' || fail "it is still in use"
}

shared_without_ipv6() {
  echo "== the program behind a provider that shares its address, without IPv6"
  program_home_starts 100.64.77.2 no
  router_starts yes yes
  starts on
  makes_admin
  looks_again
  is_so '.open == null and .problem.problem == "shared_address" and .sharing == "shared"'
  until_true leads_to A $name $home_address
  leads_to A $second "" || fail "the second name leads somewhere"
  warns shared_address || fail "it warns: $(v1 GET warnings)"
  looks_again
  [ "$(grep -c "your provider or a second router has" "$folder/log")" = 1 ] || fail "the log says it more than once, or never"
  if is_open; then fail "it is open"; fi
  [[ $(rustfin outside-access status) == *"use Tailscale"* ]] || fail "status"
}

# The provider starts to share its address, and stops again.
provider_changes() {
  echo "== the provider starts to share its address, and later doesn't any more"
  program_home_starts $ipv4 yes
  router_starts yes yes
  starts on
  makes_admin
  looks_again
  is_so '.open.over == "ipv4"'
  until_true leads_to A $second $home_address
  until_true has_ended "keep the server's name right"
  provider_shares
  # First the new way. The old one goes once the DNS host has the new record.
  looks_again
  is_so '.open.over == "ipv6" and .sharing == "shared"'
  in_file '.held | length == 2' || fail "it closed the old one before the name leads to the new one"
  until_true leads_to AAAA $name 2001:db8:77:1::2
  until_true has_ended "keep the server's name right"
  gets_in outside $name 6
  looks_again
  is_so '.open.over == "ipv6" and .may_be_open == false'
  in_file '.held | length == 1' || fail "the old one is still there"

  at provider nft delete table ip nat
  # It tried IPv4 less than an hour ago.
  looks_again
  is_so '.open.over == "ipv6" and .sharing == "own"'
  is_killed
  jq '.ipv4_tried_at -= 3600000' "$folder/config/outside-access.json" >"$folder/edited"
  cat "$folder/edited" >"$folder/config/outside-access.json"
  starts on
  signs_in
  until_true has_ended "keep the server's name right"
  looks_again
  is_so '.open.over == "ipv4"'
  until_true leads_to A $name 9.0.77.2
  until_true leads_to AAAA $name ""
  gets_in outside $name 4
  until_true has_ended "keep the server's name right"
  looks_again
  # Closed, or refused by miniupnpd 2.3.4 and over within 2 minutes.
  in_file '[.held[] | select(.counts_until == null)] | all((.opening.ends_at / 1000 - now) <= 120)' || fail "the old one is still there"
}

provider_changes_without_ipv6() {
  echo "== the provider starts to share its address, and there is no IPv6"
  program_home_starts $ipv4 no
  router_starts yes yes
  starts on
  makes_admin
  looks_again
  is_so '.open.over == "ipv4"'
  until_true leads_to A $second $home_address
  until_true has_ended "keep the server's name right"
  provider_shares
  looks_again
  is_so '.open == null and .problem.problem == "shared_address"'
  if is_open; then fail "the port is still open"; fi
}

# killed <what the router has on> <IPv4 or IPv6>
killed() {
  local on=$1 over=$2 before mode address=9.0.77.2
  echo "== the program is killed, and started again: $over, UPnP and PCP: $on"
  program_home_starts "$([ "$over" = ipv4 ] && echo $ipv4 || echo 100.64.77.2)" yes
  # shellcheck disable=SC2086
  router_starts $on
  starts on
  makes_admin
  looks_again
  is_so ".open.over == \"$over\""
  is_killed
  is_open || fail "it closed the port, so this shows nothing"
  before=$(at router nft list ruleset | grep 8421)
  starts on
  signs_in
  until_true shows ".open.over == \"$over\" and .problem == null"
  looks_again
  [ "$before" = "$(at router nft list ruleset | grep 8421)" ] || fail "the router has another opening"
  in_file '.held | length == 1' || fail "there is a second one"
  for mode in off by_hand; do
    is_killed
    is_open || fail "it closed the port, so this shows nothing"
    starts $mode
    signs_in
    if [ "$over" = ipv4 ]; then
      until_true is_closed
      until_true in_file '.held == []'
    else
      # Closed, or refused by miniupnpd 2.3.4 and over within 2 minutes.
      until_true in_file 'all(.held[]; (.opening.ends_at / 1000 - now) <= 120)'
    fi
    is_so ".mode == \"$mode\" and .open.asked == null"
    [ $mode = by_hand ] || { stops; starts on; signs_in; until_true shows ".open.over == \"$over\""; }
  done
  stops
}

# The answers of the router get lost, and so does what the server asks after that.
cut_off() {
  echo "== a stop while a router is asked that is slow"
  program_home_starts $ipv4 yes
  router_starts no yes
  at router nft add chain inet filter lost '{ type filter hook output priority 0; }'
  at router nft add rule inet filter lost udp sport 5351 drop
  starts on
  makes_admin
  until_true starts_job "look after outside access"
  until_true is_open
  at router nft insert rule inet filter input iifname lan udp dport 5351 drop
  stops
  is_open || fail "nothing was left, so this shows nothing"
  in_file '.held | length > 0 and all(.[]; .counts_until == null)' || fail "the file doesn't know it"
  grep -q "it can stay open until" "$folder/log" || fail "the log doesn't say it"
  # Asking in all the other ways would take longer than jobs get at a stop.
  if grep -q "a job was still running" "$folder/log"; then fail "it went on asking"; fi
  rustfin outside-access status >"$folder/shown"
  grep -q "may still let TCP port 8421 in" "$folder/shown" || fail "status"

  at router nft delete chain inet filter lost
  at router nft flush chain inet filter input
  starts off
  until_true is_closed
}

# The requests then come from the router itself.
behind_odd=$'http_port=5000\nsecure_mode=no'
# With the UPnP of a router that does the odd things in the file `odd`.
odd_router_starts() {
  router_starts yes no "$behind_odd"
  echo "$1" >"$folder/odd"
  at router nft add rule inet filter prerouting iifname lan tcp dport 5000 redirect to :5001
  odd_answers_start
}
odd_answers_start() {
  at router python3 "$odd_router" "$folder" >"$folder/odd.log" 2>&1 &
  until_true at home curl -s http://10.77.0.1:5000/
}
# A request can come so late only for a minute.
a_minute_ago() {
  jq '.held |= map(.opening.unclear_at -= 60000)' "$folder/config/outside-access.json" >"$folder/edited"
  cat "$folder/edited" >"$folder/config/outside-access.json"
}
knows_it() { in_file '.held | length == 1'; }

only_without_an_end() {
  echo "== a router that can only open a port without an end"
  program_home_starts $ipv4 no
  odd_router_starts forever
  starts on
  makes_admin
  looks_again
  is_so '.open == null and .problem.problem == "router_refused" and .may_be_open == false'
  is_so '[.answers[] | .asked] == ["upnp", "pcp", "nat_pmp"] and (.answers[0].said | test("without an end"))'
  is_closed || fail "it opened the port all the same"
  [[ $(rustfin outside-access status) == *"Open the port there by hand"* ]] || fail "status"
}

# opens_for_longer <week or endless> <what it says of that>
opens_for_longer() {
  echo "== a router that says yes to an hour, and opens the port for longer: $1"
  program_home_starts $ipv4 no
  odd_router_starts "$1"
  starts on
  makes_admin
  looks_again
  is_so '.open == null and .problem.problem == "router_refused" and .may_be_open == false'
  is_so ".answers[0] | .asked == \"upnp\" and (.said | test(\"$2.*so we closed that again\"))"
  is_closed || fail "it is open"

  echo "   and refuses to close it"
  echo "$1 keeps" >"$folder/odd"
  looks_again
  is_open || fail "the router closed it, so this shows nothing"
  is_so '.open == null and .may_be_open'
  in_file '.held | length == 1 and .[0].opening.ends_at / 1000 - now > 600000' || fail "the file doesn't say for how long"
  is_killed
  a_minute_ago
  echo "$1" >"$folder/odd"
  starts off
  until_true in_file '.held == []'
  is_closed || fail "it is open"
}

opens_for_less() {
  echo "== a router that says yes to an hour, and opens the port for half of it"
  program_home_starts $ipv4 no
  odd_router_starts "lasts 1800"
  starts on
  makes_admin
  looks_again
  is_so '.open | .asked == "upnp" and (.ends_at / 1000 - now | . > 1700 and . <= 1800)'
  is_open || fail "it is closed"

  echo "   and for less than the time between two looks"
  echo "lasts 60" >"$folder/odd"
  looks_again
  is_so '.open == null and .problem.problem == "router_refused" and .may_be_open == false'
  is_so '.answers[0].said | test("for 1 minute in place of 60, so we closed that again")'
  is_closed || fail "it is open"
}

another_program() {
  echo "== after a crash and a restart of the router, another program on this machine has the port"
  program_home_starts $ipv4 no
  router_starts yes no
  starts on
  makes_admin
  looks_again
  is_open || fail "it didn't open"
  is_killed
  router_restarts yes no http_port=5000
  local service=urn:schemas-upnp-org:service:WANIPConnection:1
  at home curl -fsS http://10.77.0.1:5000/ctl/IPConn -H "SOAPAction: \"$service#AddPortMapping\"" -H "Content-Type: text/xml" \
    -d "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><u:AddPortMapping xmlns:u=\"$service\">
<NewRemoteHost></NewRemoteHost><NewExternalPort>8421</NewExternalPort><NewProtocol>TCP</NewProtocol><NewInternalPort>9443</NewInternalPort>
<NewInternalClient>10.77.0.2</NewInternalClient><NewEnabled>1</NewEnabled><NewPortMappingDescription>other</NewPortMappingDescription>
<NewLeaseDuration>3600</NewLeaseDuration></u:AddPortMapping></s:Body></s:Envelope>" >/dev/null
  starts off
  until_true in_file '.held == []'
  [[ $(at router nft list ruleset) == *"10.77.0.2:9443"* ]] || fail "it closed the port of the other program"
}

gives_a_day() {
  echo "== a router with PCP and NAT-PMP that gives a day in place of an hour"
  program_home_starts $ipv4 yes
  router_starts no yes
  # It is asked for a day then, and gives it.
  at router nft add chain inet filter longer '{ type filter hook input priority -2; }'
  at router nft add rule inet filter longer udp dport 5351 @th,64,8 2 @th,96,32 3600 @th,96,32 set 86400
  at router nft add rule inet filter longer udp dport 5351 @th,64,8 0 @th,128,32 3600 @th,128,32 set 86400
  starts on
  makes_admin
  looks_again
  is_so '.open == null and .problem.problem == "router_refused" and .may_be_open == false'
  is_so '[.answers[] | select(.said // "" | test("for 1440 minutes in place of 60, so we closed that again")) | "\(.asked) \(.over)"] | sort == ["nat_pmp ipv4", "pcp ipv4", "pcp ipv6"]'
  is_closed || fail "it is open"

  echo "   and doesn't close it at once"
  at router nft add chain inet filter lost '{ type filter hook input priority -1; }'
  # Without a time, PCP and NAT-PMP mean: close it.
  at router nft add rule inet filter lost udp dport 5351 @th,64,8 2 @th,96,32 0 drop
  at router nft add rule inet filter lost udp dport 5351 @th,64,8 0 @th,128,32 0 drop
  looks_again
  is_so '.open == null and .may_be_open'
  lasts_a_day='.held | length == 3 and all(.[]; .opening.ends_at / 1000 - now > 80000)'
  in_file "$lasts_a_day" || fail "the file doesn't say for how long"
  # Silence says nothing about how long.
  at router nft insert rule inet filter input iifname lan udp dport 5351 drop
  looks_again
  in_file "$lasts_a_day" || fail "after silence the file says that it ends sooner"
  is_killed
  is_open || fail "nothing was left, so this shows nothing"
  for chain in longer lost; do at router nft delete chain inet filter $chain; done
  at router nft flush chain inet filter input
  starts off
  # Not by the file: miniupnpd refuses to close over PCP what it closed over NAT-PMP already.
  until_true is_closed
}

secretive_router() {
  echo "== a router that doesn't tell whose port it is"
  program_home_starts $ipv4 no
  odd_router_starts secretive
  starts on
  makes_admin
  looks_again
  is_so '.open.asked == "upnp"'
  stops
  is_closed || fail "it didn't close its own"
  in_file '.held == []' || fail "the file"

  echo "   and gave ours to another device after a restart"
  starts on
  signs_in
  until_true shows '.open.asked == "upnp"'
  is_killed
  router_restarts yes no "$behind_odd"
  odd_answers_start
  step phone "open ipv4" '.opened.way == "upnp"'
  starts off
  until_true in_file '.held == []'
  [[ $(at router nft list ruleset) == *dnat*10.77.0.3:8421* ]] || fail "it closed the port of the other device"
}

over_while_it_was_off() {
  echo "== the program was killed, and starts again when its opening is over and the DNS host refuses the token"
  program_home_starts $ipv4 no
  router_starts yes yes
  starts on
  makes_admin
  looks_again
  is_so '.open.over == "ipv4"'
  is_killed
  router_restarts
  jq '.held |= map(.counts_until = 1000 | .opening.ends_at = 1000)' "$folder/config/outside-access.json" >"$folder/edited"
  cat "$folder/edited" >"$folder/config/outside-access.json"
  gives_token wrong-token
  starts on
  signs_in
  until_true shows '.problem.problem == "https_not_working"'
  is_so '.open == null'
  is_closed || fail "it is open while the DNS host refuses the token"
}

# slow_router <seconds>
slow_router() {
  echo "== a router that takes $1 seconds to open a port"
  program_home_starts $ipv4 no
  odd_router_starts "slow $1"
  starts on
  makes_admin
  until_true starts_job "look after outside access"
  until_true knows_it
  stops
  # Whatever it was asked it has done by then.
  sleep "$1"
  sleep 1
  is_closed || knows_it || fail "nobody knows about the open port"
  if knows_it && grep -q "the port on the router is closed" "$folder/log"; then fail "it says that the port is closed"; fi

  echo "   and while the server runs"
  starts on
  signs_in
  looks_again
  sleep "$1"
  is_closed || shows '.open or .may_be_open' >/dev/null || fail "nobody knows about the open port"
  stops
  is_closed || knows_it || fail "nobody knows about the open port"
  : >"$folder/odd"
  if knows_it; then a_minute_ago; fi
  starts off
  until_true is_closed
  until_true in_file '.held == []'
}

# unclear_answers <garbage or cut>
unclear_answers() {
  echo "== a router that opens the port, and then its answer is: $1"
  program_home_starts $ipv4 no
  odd_router_starts "$1"
  starts on
  makes_admin
  looks_again
  is_so '.open == null and .problem.problem == "router_refused" and .may_be_open and any(.answers[]; .said != null)'
  knows_it || fail "the file doesn't know it"
  # It was closed right away, but the request could still have been on its way.
  is_closed || fail "it is open"
  is_killed
  a_minute_ago
  starts off
  until_true in_file '.held == []'
}

answers_lost() {
  echo "== the program with a router whose answers get lost"
  program_home_starts $ipv4 yes
  router_starts no yes
  at router nft add chain inet filter lost '{ type filter hook output priority 0; }'
  at router nft add rule inet filter lost udp sport 5351 drop
  starts on
  makes_admin
  looks_again
  is_so '.open == null and .problem.problem == "router_refused" and .may_be_open and any(.answers[]; .said == null)'
  numbers='[.held[].opening.way | select(type == "object")] | sort'
  jq "$numbers" "$folder/config/outside-access.json" >"$folder/before"
  looks_again
  jq "$numbers" "$folder/config/outside-access.json" | cmp - "$folder/before" || fail "it asked with other numbers"

  echo "   the router answers again: what is beside the one in use stays"
  at router nft delete chain inet filter lost
  at router nft flush chain inet filter input
  looks_again
  is_so '.open.over == "ipv4" and .open.asked == "pcp"'
  is_open || fail "it closed the one in use"
  gets_in outside $name 4
  looks_again
  is_open || fail "it closed the one in use"

  echo "   silent while something is open: that changes nothing"
  at router nft insert rule inet filter input iifname lan udp dport 5351 drop
  looks_again
  is_so '.open.over == "ipv4" and .problem == null'
  comes_in outside $name 4 >/dev/null || fail "nobody gets in"

  echo "   silent until what the router last said is over"
  is_killed
  jq '.held |= map(if .counts_until then .counts_until = 1000 else . end)' "$folder/config/outside-access.json" >"$folder/edited"
  cat "$folder/edited" >"$folder/config/outside-access.json"
  starts on
  signs_in
  until_true shows '.open == null'
}

# Counts what asks the router for something, before anything else sees it. The last one is the page of miniupnpd's
# UPnP.
counts_questions() {
  at router nft -f - <<'RULES'
table inet count {
  chain asked {
    type filter hook prerouting priority -300;
    iifname "lan" udp dport { 1900, 5351 } counter
    iifname "lan" ip daddr { 10.77.0.1, 239.255.255.250 } tcp dport != 53 counter
  }
}
RULES
}
asked_nothing() {
  [ "$(at router nft list table inet count | grep -c "packets 0 ")" = 2 ] || fail "it asked the router: $(at router nft list table inet count)"
}

by_hand_after_a_crash() {
  echo "== a crash, and then the owner opens the same port, with a rule that looks like the server's"
  program_home_starts $ipv4 no
  router_starts yes yes
  starts on
  makes_admin
  looks_again
  is_open || fail "it didn't open"
  is_killed
  counts_questions
  starts by_hand
  signs_in
  looks_again
  is_so '.open.over == "ipv4" and .open.asked == null and .may_be_open'
  [[ $(rustfin outside-access status) == *"so that ends by itself"* ]] || fail "status"
  stops
  is_open || fail "it closed the port of the owner"
  asked_nothing
}

by_hand() {
  echo "== the owner opens the port, with a server that must not ask the router"
  program_home_starts $ipv4 yes
  rm "$folder/config/secrets/dns-token"
  router_starts yes yes
  counts_questions
  at router nft add rule inet filter prerouting ip daddr $ipv4 tcp dport 8421 dnat ip to $home_address
  at router nft insert rule inet filter forward tcp dport 8421 accept
  starts by_hand
  makes_admin
  looks_again
  is_so '.open.over == "ipv4" and .open.asked == null and .open.ends_at == null and .sharing == "own" and .problem == null'
  is_so ".records | map(\"\(.name) \(.kind) \(.content)\") == [\"$name A 9.0.77.2\", \"$second A $home_address\"]"
  rustfin outside-access status >"$folder/shown"
  grep -q "  $second A $home_address" "$folder/shown" || fail "status doesn't show the records"
  visitor_uses 9.0.77.2
  stops
  asked_nothing

  echo "   in a container with a network of its own"
  container=yes starts on
  signs_in
  until_true shows '.problem.problem == "needs_host_network"'
  warns needs_host_network || fail "it warns: $(v1 GET warnings)"
  stops
  asked_nothing

  echo "   shared, with IPv6"
  provider_shares
  starts by_hand
  signs_in
  until_true shows '.open.over == "ipv6" and .sharing == "shared"'
  stops

  echo "   shared, without IPv6: the owner can have opened the port on both routers"
  starts by_hand RUSTFIN_HTTP__ADDRESS=0.0.0.0
  signs_in
  until_true shows '.open.over == "ipv4" and .sharing == "shared" and .problem == null'
  is_so '.records[0].content == "9.0.88.2"'
  [[ $(rustfin outside-access status) == *"open on every router on the way"* ]] || fail "status"
  stops

  echo "   in such a container, whose own router always looks as if the address is shared"
  container=yes starts by_hand RUSTFIN_HTTPS__HOME_ADDRESS=192.168.77.9
  signs_in
  looks_again
  is_so '.sharing == "not_known" and .open.over == "ipv4" and .records[1].content == "192.168.77.9"'
}
# As if the owner had made the record.
visitor_uses() {
  at outside curl -fsS -m 3 --cacert "$folder/ca.pem" --resolve "$name:8421:$1" "https://$name:8421/health" >/dev/null || fail "nobody gets in"
}

router_forgets() {
  echo "== the router restarts while the program runs"
  program_home_starts $ipv4 yes
  router_starts yes yes
  starts on
  makes_admin
  looks_again
  gets_in outside $name 4
  router_restarts
  stays_out outside $name 4
  looks_again
  is_so '.open.over == "ipv4"'
  gets_in outside $name 4

  echo "   and gives the port to another device"
  router_restarts
  step phone "open ipv4" '.opened.way == "upnp"'
  looks_again
  # The router refused at once, so all other ways were tried at once too.
  is_so '.open.over == "ipv6" and .problem == null'
  is_so '[.answers[] | select(.over == "ipv4" and .said != null) | .asked] == ["upnp", "pcp", "nat_pmp"]'
  until_true leads_to AAAA $name 2001:db8:77:1::2
  until_true has_ended "keep the server's name right"
  looks_again
  [[ $(at router nft list ruleset) == *dnat*10.77.0.3:8421* ]] || fail "it closed the port of the other device"
}

everything_refused() {
  echo "== a router that refuses everything"
  program_home_starts $ipv4 yes
  starts on
  makes_admin
  looks_again
  is_so '.open == null and .problem.problem == "router_refused" and .may_be_open == false and (.answers | length) == 5'
  warns router_refused || fail "it warns: $(v1 GET warnings)"
  until_true leads_to A $name $home_address
  rustfin outside-access status >"$folder/shown"
  for text in "Nobody gets in from outside" "Your router didn't open the port" "UPnP over IPv4: " "PCP over IPv6: "; do
    grep -q "$text" "$folder/shown" || fail "status doesn't say: $text"
  done
}

# HTTPS doesn't work any more while the port is open.
https_ends() {
  echo "== the certificate can't be used any more while the port is open"
  program_home_starts $ipv4 no
  router_starts yes yes
  starts on
  makes_admin
  looks_again
  is_so '.open.over == "ipv4"'
  until_true leads_to A $name 9.0.77.2
  is_killed
  rm "$folder/own.pem"
  starts on
  signs_in
  until_true shows '.problem.problem == "https_not_working"'
  until_true is_closed
  until_true leads_to A $name $home_address
}

root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
trap 'kill $(jobs -rp) 2>/dev/null; wait; exit 1' HUP INT PIPE TERM
certificate() { # <file> <names>, signed by the test's own authority.
  openssl req -newkey rsa:2048 -nodes -keyout "$1.key" -subj "/CN=made up" -out "$1.csr" 2>/dev/null
  openssl x509 -req -in "$1.csr" -CA "$root/ca.pem" -CAkey "$root/ca.key" -days 90 -out "$1.pem" \
    -extfile <(echo "subjectAltName=$2") 2>/dev/null
}
openssl req -x509 -newkey rsa:2048 -nodes -keyout "$root/ca.key" -subj "/CN=Test authority" -days 90 -out "$root/ca.pem" 2>/dev/null
certificate "$root/stand-ins" "DNS:api.cloudflare.com,IP:1.1.1.1"
certificate "$root/own" "DNS:*.example.com"

count=0 failed=0 wanted=" $* "
# runs <case> [what it takes]: beside the others, and shows its output when it is done.
runs() {
  if [ "$wanted" != "  " ] && [[ "$wanted" != *" $1 "* ]]; then return; fi
  while [ "$(jobs -rp | wc -l)" -ge "$(nproc)" ]; do wait -n || failed=1; done
  count=$((count + 1))
  {
    (
      # The number of this run is in it, so that two runs don't meet.
      number=$$-$count folder=$root/$count SECONDS=0
      set -E
      trap home_ends EXIT
      trap 'exit 1' HUP INT PIPE TERM
      trap 'fail "line $LINENO: $BASH_COMMAND"' ERR
      mkdir "$folder"
      cp "$root"/{ca,own,stand-ins}.pem "$root"/{own,stand-ins}.key "$folder"
      "$@"
      echo "   as it should be, after $SECONDS seconds"
    ) >"$root/$count.log" 2>&1 &
    wait $! && status=0 || status=1
    cat "$root/$count.log"
    exit $status
  } &
}

# The slowest first.
runs answers_lost
runs gives_a_day
runs opens_for_less
runs another_program
runs cut_off
runs with_everything_off
runs by_hand
runs by_hand_after_a_crash
runs slow_router 7
runs slow_router 2
runs dns_host_silent
runs own_address yes
runs own_address no
runs provider_changes
runs provider_changes_without_ipv6
runs killed "yes no" ipv4
runs killed "no yes" ipv4
runs killed "yes yes" ipv6
runs killed "yes no" ipv6
runs shared_with_ipv6
runs shared_without_ipv6
runs waits_for_everything
runs router_forgets
runs everything_refused
runs https_ends
runs unclear_answers garbage
runs unclear_answers cut
runs only_without_an_end
runs opens_for_longer week "for 10080 minutes in place of 60"
runs opens_for_longer endless "without an end"
runs secretive_router
runs over_while_it_was_off
runs second_name_taken
runs behind_a_proxy
runs with_own_address yes
runs with_own_address no
runs with_shared_address "a provider that shares its address" 100.64.77.2
runs with_shared_address "a second router in front" 192.168.77.2
runs with_a_wrong_name
runs with_a_vpn
runs with_a_new_address
runs without_upnp
runs without_pcp
runs with_ports_that_answer
runs with_lost_answers
# What the router has on, how to open, how that works, and the address to visit.
runs with_a_restart yes no ipv4 '. == "upnp"' $ipv4
runs with_a_restart no yes ipv4 .pcp $ipv4
runs with_a_restart yes yes nat_pmp '. == "nat_pmp"' $ipv4
runs with_a_restart no yes ipv6 .pcp "$ipv6"
runs with_a_restart yes no ipv6 .upnp_pinhole "$ipv6"
runs with_the_port_taken
while [ -n "$(jobs -p)" ]; do wait -n || failed=1; done
[ $count != 0 ] || { echo "there is no such case" >&2; exit 1; }
[ $failed = 0 ] || { echo "something is wrong: see above" >&2; exit 1; }
echo "all as it should be"
