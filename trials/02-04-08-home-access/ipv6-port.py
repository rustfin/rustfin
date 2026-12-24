# Asks the router over PCP (RFC 6887) to let one TCP port in over IPv6, for a limited time. Used by hand in trial 8.
# ipv6-port.py <this server's global IPv6 address> <router's IPv6 address> <interface> <port> <seconds; 0 ends it>
import hashlib, ipaddress, socket, struct, sys

RESULTS = ["success", "unsupported version", "not authorized", "malformed request", "unsupported opcode",
           "unsupported option", "malformed option", "network failure", "no resources", "unsupported protocol",
           "over the quota", "can't provide that address", "address mismatch", "too many remote peers"]
own, router, interface, port, seconds = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
address = ipaddress.ip_address(own).packed
# The router only ends or renews an opening for whoever sends the same number again.
nonce = hashlib.sha256(f"{own} {port}".encode()).digest()[:12]
wanted = (port, address) if seconds else (0, bytes(16))
request = struct.pack(">BBHI", 2, 1, 0, seconds) + address + nonce + struct.pack(">B3xHH", 6, port, wanted[0]) + wanted[1]
with socket.socket(socket.AF_INET6, socket.SOCK_DGRAM) as udp:
    udp.settimeout(3)
    udp.bind((own, 0))
    udp.connect((router, 5351, 0, socket.if_nametoindex(interface)))
    udp.send(request)
    try:
        answer = udp.recv(1100)
    except (TimeoutError, ConnectionRefusedError) as error:
        sys.exit(f"the router doesn't answer PCP over IPv6: {error!r}")
result, lifetime = answer[3], struct.unpack(">I", answer[4:8])[0]
print(RESULTS[result] if result < len(RESULTS) else result, "for", lifetime, "seconds")
if result == 0 and len(answer) >= 60:
    print("outside:", ipaddress.ip_address(answer[44:60]), "port", struct.unpack(">H", answer[42:44])[0])
