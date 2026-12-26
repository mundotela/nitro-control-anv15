//! `sd_notify` mínimo, sem biblioteca: um datagrama UNIX para
//! `NOTIFY_SOCKET`. Sem o systemd, a variável não existe e vira no-op.

use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::UnixDatagram;

pub fn notify(msg: &str) {
    let Ok(addr) = std::env::var("NOTIFY_SOCKET") else {
        return;
    };
    let Ok(sock) = UnixDatagram::unbound() else {
        return;
    };
    if let Some(name) = addr.strip_prefix('@') {
        if let Ok(sa) = <std::os::unix::net::SocketAddr as SocketAddrExt>::from_abstract_name(name)
        {
            let _ = sock.send_to_addr(msg.as_bytes(), &sa);
        }
    } else {
        let _ = sock.send_to(msg.as_bytes(), &addr);
    }
}
