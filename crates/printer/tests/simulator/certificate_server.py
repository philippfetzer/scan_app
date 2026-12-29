"""Single local TLS handshake with a fixed test certificate. No issuer downloads."""
from pathlib import Path
import socket
import ssl

data = Path(__file__).resolve().parents[1] / "data"
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(data / "fetching-cert.pem", data / "foreign-key.pem")
with socket.socket() as listener:
    listener.settimeout(20)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    print(listener.getsockname()[1], flush=True)
    connection, _ = listener.accept()
    with connection:
        connection.settimeout(20)
        with context.wrap_socket(connection, server_side=True) as tls:
            try:
                assert not tls.recv(1), "unexpected application data"
            except ConnectionResetError:
                pass
