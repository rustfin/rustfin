#!/bin/sh
# Makes up a home network out of network namespaces, with a real router program (miniupnpd), a provider and an
# internet of one machine, and tries router.rs in it. Nothing is connected to the real network.
# Needs Linux, sudo, nft, jq, openssl, python3 and miniupnpd, or its path in MINIUPNPD.
#
#   rf-home  --\
#               rf-router -- rf-provider -- rf-outside (a visitor, and 1.1.1.1)
#   rf-phone --/
set -eu
cd "$(dirname "$0")/.."
miniupnpd=$(command -v "${MINIUPNPD:-miniupnpd}") || { echo "miniupnpd isn't here" >&2; exit 1; }
tests=$(cargo test --locked --no-run --bin rustfin --message-format=json | jq -r 'select(.profile.test).executable')

folder=$(mktemp -d)
export folder
names="home phone router provider outside"
trap 'home_ends; rm -rf "$folder"' EXIT
trap 'exit 1' HUP INT PIPE TERM

# at <who> <command>: runs it there, as root.
at() {
  where=$1
  shift
  sudo ip netns exec "rf-$where" "$@"
}

# Waits up to 20 seconds.
until_true() {
  for _ in $(seq 100); do
    if "$@" >/dev/null 2>&1; then return; fi
    sleep 0.2
  done
  echo "never came true: $*" >&2
  exit 1
}

fail() {
  echo "FAILED: $*" >&2
  { cat "$folder/answer"; echo; tail -n 20 "$folder/router.log"; } >&2 2>/dev/null || true
  exit 1
}

# link <who> <name of its card> <who> <name of its card>
link() {
  sudo ip link add "$2" netns "rf-$1" type veth peer name "$4" netns "rf-$3"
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
  wan=$1 net=${1%.*}
  for name in $names; do
    sudo ip netns add "rf-$name"
    made="$made $name"
    # Otherwise a new IPv6 address can't be used for a second or two.
    at "$name" sysctl -qw net.ipv6.conf.default.accept_dad=0
    at "$name" ip link set lo up
  done
  for name in router provider; do
    at "$name" sysctl -qw net.ipv4.ip_forward=1 net.ipv6.conf.all.forwarding=1
  done

  at router ip link add lan type bridge
  at router ip link set lan up
  at router ip addr add 10.77.0.1/24 dev lan
  number=2
  for name in home phone; do
    link "$name" eth0 router "$name"
    at router ip link set "$name" master lan
    at "$name" ip addr add 10.77.0.$number/24 dev eth0
    at "$name" ip route add default via 10.77.0.1
    number=$((number + 1))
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
    number=2
    for name in home phone; do
      at "$name" ip addr add 2001:db8:77:1::$number/64 dev eth0
      at "$name" ip route add default via fe80::1 dev eth0
      number=$((number + 1))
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
    at provider nft -f - <<'RULES'
table ip nat {
  chain postrouting { type nat hook postrouting priority 100; oifname "internet" masquerade; }
}
RULES
  fi

  at outside python3 -c "$trace" "$folder/1.1.1.1.pem" 2>"$folder/trace.log" &
  # In place of the server.
  at home python3 -m http.server 8421 --bind :: --directory "$folder/page" >/dev/null 2>&1 &
  until_true at home curl -sf --cacert "$folder/1.1.1.1.pem" https://1.1.1.1/cdn-cgi/trace
  until_true at home curl -sf http://127.0.0.1:8421/
}

# Everything this home needs of 1.1.1.1.
trace='
import http.server, ssl, sys
class Trace(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = f"fl=1\nip={self.client_address[0]}\n".encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
server = http.server.HTTPServer(("1.1.1.1", 443), Trace)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(sys.argv[1])
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
'

# Ends every program in it, and takes it away. Only what this run made: another may be running.
made=
home_ends() {
  for name in $made; do programs_end "$name"; done
  for name in $made; do sudo ip netns del "rf-$name"; done
  made=
}

nobody_at() { [ -z "$(sudo ip netns pids "rf-$1")" ]; }

programs_end() {
  # One can end by itself in between.
  sudo ip netns pids "rf-$1" | xargs -r sudo kill 2>/dev/null || true
  until_true nobody_at "$1"
}

# router_starts <UPnP: yes or no> <PCP and NAT-PMP: yes or no> [another setting of miniupnpd]
router_starts() {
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

listens() { at "$1" ss -Huln | grep -q ":$2 "; }

# The router was switched off and on: it forgets what it opened.
router_restarts() {
  programs_end router
  for chain in miniupnpd prerouting_miniupnpd postrouting_miniupnpd; do
    at router nft flush chain inet filter "$chain"
  done
  router_starts "$@"
}

# step <who> <what> <what jq has to find true in the answer>
step() {
  # A proxy that isn't there: the server must not use one to learn its own address.
  at "$1" sudo -u "$(id -un)" env MADE_UP_HOME="$folder" STEP="$2" HTTPS_PROXY=http://127.0.0.1:9 \
    SSL_CERT_FILE="$folder/1.1.1.1.pem" \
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
is_open() { at router nft list ruleset | grep -q 8421; }

ipv4=9.0.77.2 ipv6="[2001:db8:77:1::2]"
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
  home_starts $ipv4 "$1"
  router_starts yes yes
  step home look "$own"
  opens ipv4 '. == "upnp"' $ipv4
  opens nat_pmp '. == "nat_pmp"' $ipv4
  if [ "$1" = yes ]; then opens ipv6 .pcp "$ipv6"; else step home home ".ipv6 == null"; fi
  trace_ends
  step home look "$own"
  home_ends
}

# with_shared_address <what is in front of the router> <the router's outside address>
with_shared_address() {
  echo "== $1"
  home_starts "$2" yes
  router_starts yes yes
  step home look "$shared"
  step home "open ipv4" "$refused 3 and .maybe_open == []"
  opens ipv6 .pcp "$ipv6"
  trace_ends
  step home look "$not_known"
  home_ends
}

with_a_wrong_name() {
  echo "== a router that names an address it doesn't have"
  home_starts $ipv4 no
  router_starts yes yes ext_ip=9.0.55.5
  step home look '.address == "9.0.77.2" and .sharing == "shared"'
  trace_ends
  step home look '.address == "9.0.55.5" and .sharing == "shared"'
  home_ends
}

with_a_vpn() {
  echo "== a VPN on this machine takes what goes to the internet"
  home_starts $ipv4 no
  link home tunnel outside tunnel
  at home ip addr add 9.0.99.9/24 dev tunnel
  at outside ip addr add 9.0.99.1/24 dev tunnel
  at home ip route add default via 9.0.99.1 table 99
  at home ip rule add table 99 priority 20
  at home ip rule add table main suppress_prefixlength 0 priority 10
  step home look "$not_known"
  router_starts yes yes
  step home look '.address == "9.0.77.2" and .sharing == "not_known"'
  home_ends
}

with_a_new_address() {
  echo "== this machine gets another address, and another device the old one"
  home_starts $ipv4 no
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
  home_ends
}

with_ports_that_answer() {
  echo "== the owner opened the port on the router"
  home_starts $ipv4 no
  at router nft add rule inet filter prerouting ip daddr $ipv4 tcp dport 8421 dnat ip to 10.77.0.2
  at router nft insert rule inet filter forward tcp dport 8421 accept
  visit reached $ipv4
  step home look "$own"
  echo "== a router that takes connections on every port"
  at router python3 -m http.server 8080 >/dev/null 2>&1 &
  at router nft add rule inet filter prerouting ip daddr $ipv4 tcp dport 49152-65535 redirect to :8080
  until_true at home curl -s http://$ipv4:50000/
  step home look "$own"
  home_ends
}

with_lost_answers() {
  echo "== a router whose answers get lost"
  home_starts $ipv4 yes
  router_starts no yes
  while read -r kind address asked <&3; do
    at router nft add chain inet filter lost '{ type filter hook output priority 0; }'
    at router nft add rule inet filter lost udp sport 5351 drop
    step home "open $kind" ".opened == null and (.maybe_open | length) == $asked"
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
  home_ends
}

without_upnp() {
  echo "== a router with PCP and without UPnP, and another device that says it is a router"
  home_starts $ipv4 yes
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
  home_ends
}

without_pcp() {
  echo "== a router with UPnP and without PCP"
  home_starts $ipv4 yes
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
  home_ends
}

with_everything_off() {
  echo "== a router that opens nothing"
  home_starts $ipv4 yes
  step home look "$own"
  step home "open ipv4" "$refused 3 and .maybe_open == []"
  step home "open ipv6" "$refused 2"
  echo "== a router that is silent"
  at router nft add rule inet filter input meta l4proto '{ tcp, udp }' drop
  step home look '.address == "9.0.77.2" and .sharing == "not_known"'
  step home "open ipv4" "$refused 3 and all(.refusals[]; .said == null)"
  step home "open ipv6" "$refused 2 and all(.refusals[]; .said == null)"
  visit not $ipv4
  home_ends
}

with_a_restart() {
  echo "== a router that restarts and forgets"
  home_starts $ipv4 yes
  # What the router has on, how to open, how that works, and the address to visit.
  while read -r upnp pcp kind way address <&3; do
    echo "   $kind, UPnP: $upnp, PCP: $pcp"
    router_restarts "$upnp" "$pcp"
    step home "open $kind" ".opened.way | $way"
    visit reached "$address"
    router_restarts "$upnp" "$pcp"
    visit not "$address"
    step home renew "$again"
    visit reached "$address"
    router_restarts "$upnp" "$pcp"
    # It may refuse to close what it doesn't have. Trying must not open it.
    for _ in 1 2; do
      step home close "true"
      visit not "$address"
      if is_open; then fail "closing opened the port"; fi
    done
  done 3<<LIST
yes no ipv4 .=="upnp" $ipv4
no yes ipv4 .pcp $ipv4
yes yes nat_pmp .=="nat_pmp" $ipv4
no yes ipv6 .pcp $ipv6
yes no ipv6 .upnp_pinhole $ipv6
LIST
  home_ends
}

with_the_port_taken() {
  echo "== another device has the port"
  home_starts $ipv4 yes
  router_starts yes yes
  step phone "open ipv4" '.opened.way == "upnp"'
  mappings=$(at router nft list chain inet filter prerouting_miniupnpd)
  step home "open ipv4" "$refused 3 and (.refusals[1:] | all(.said | test(\"in place of 8421, so we closed that again\")))"
  [ "$mappings" = "$(at router nft list chain inet filter prerouting_miniupnpd)" ] || fail "the router kept another port open"
  home_ends
}

mkdir "$folder/page"
printf 'the server at home' >"$folder/page/index.html"
# Rustfin takes no certificate that could sign others.
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 -subj /CN=1.1.1.1 \
  -addext "subjectAltName=IP:1.1.1.1" -addext "basicConstraints=critical,CA:FALSE" \
  -keyout "$folder/key.pem" -out "$folder/certificate.pem" 2>/dev/null
cat "$folder/key.pem" "$folder/certificate.pem" >"$folder/1.1.1.1.pem"

with_own_address yes
with_own_address no
with_shared_address "a provider that shares its address" 100.64.77.2
with_shared_address "a second router in front" 192.168.77.2
with_a_wrong_name
with_a_vpn
with_a_new_address
without_upnp
without_pcp
with_everything_off
with_ports_that_answer
with_lost_answers
with_a_restart
with_the_port_taken
echo "all as it should be"
