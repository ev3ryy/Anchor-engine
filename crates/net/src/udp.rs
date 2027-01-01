//! Non-blocking UDP socket wrapper for the real network backend.

use std::io::ErrorKind;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};

use crate::Error;

pub struct UdpEndpoint {
    socket: UdpSocket,
}

impl UdpEndpoint {
    pub fn bind(addr: impl ToSocketAddrs) -> Result<Self, Error> {
        let socket = UdpSocket::bind(addr)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, Error> {
        Ok(self.socket.local_addr()?)
    }

    pub fn send_to(&self, data: &[u8], to: SocketAddr) -> Result<(), Error> {
        if data.len() > crate::MAX_DATAGRAM_BYTES {
            return Err(Error::Protocol("datagram exceeds protocol limit"));
        }
        let sent = self.socket.send_to(data, to)?;
        if sent != data.len() {
            return Err(Error::Protocol("partial udp send"));
        }
        Ok(())
    }

    pub fn recv_from(&self) -> Result<Option<(SocketAddr, Vec<u8>)>, Error> {
        let mut buffer = vec![0u8; 65_536];
        match self.socket.recv_from(&mut buffer) {
            Ok((len, from)) => {
                buffer.truncate(len);
                Ok(Some((from, buffer)))
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::WouldBlock | ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(None)
            }
            Err(err) => Err(Error::Io(err)),
        }
    }
}
