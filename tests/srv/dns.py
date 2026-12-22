"""Answer the SRV and address lookups of the SRV connection tests."""

import socket
import struct
import sys

ADDRESS = socket.inet_aton(sys.argv[1])
HOST = "db.example.test"
PORTS = {
    "_mongodb._tcp.one.example.test": [27017],
    "_mongodb._tcp.many.example.test": [27017, 27018, 27019],
}
A, SRV = 1, 33


def encode(name):
    return b"".join(bytes([len(label)]) + label.encode() for label in name.split(".")) + b"\0"


def question(packet):
    labels, offset = [], 12
    while length := packet[offset]:
        labels.append(packet[offset + 1:offset + 1 + length].decode().lower())
        offset += 1 + length
    kind, = struct.unpack(">H", packet[offset + 1:offset + 3])
    return ".".join(labels), kind, packet[12:offset + 5]


def answers(name, kind):
    if kind == SRV:
        return [struct.pack(">HHH", 0, 0, port) + encode(HOST) for port in PORTS.get(name, [])]
    return [ADDRESS] if kind == A and name == HOST else []


server = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
server.bind(("0.0.0.0", 53))
while True:
    packet, client = server.recvfrom(2048)
    name, kind, echoed = question(packet)
    records = answers(name, kind)
    missing = 3 if kind == SRV and not records else 0
    reply = packet[:2] + struct.pack(">HHHHH", 0x8180 | missing, 1, len(records), 0, 0) + echoed
    for record in records:
        reply += b"\xc0\x0c" + struct.pack(">HHIH", kind, 1, 5, len(record)) + record
    server.sendto(reply, client)
