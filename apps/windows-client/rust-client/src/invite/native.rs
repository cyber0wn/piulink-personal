use crate::native_files::FileRoute;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use piulink_tunnel::{
    Config, InputConfig, Lease, Role, TunnelSession, DESKTOP_FILE_RECEIVE_PORT,
};
use std::{net::Ipv4Addr, sync::atomic::AtomicBool};

pub(super) enum Failure {
    Cancelled,
    Negotiation,
}

pub(super) struct Tunnel {
    address: Ipv4Addr,
    session: TunnelSession,
}

impl Tunnel {
    pub(super) fn start(
        service_base: &str,
        lease_id: &str,
        ticket: &str,
        secret: &[u8; 32],
        address: Ipv4Addr,
        cancelled: &AtomicBool,
    ) -> Result<Self, Failure> {
        let cfg = Config::from_input(
            InputConfig {
                lease: Lease {
                    service_base: service_base.into(),
                    lease_id: lease_id.into(),
                    ticket: ticket.into(),
                    transport_key: URL_SAFE_NO_PAD.encode(secret),
                    source_client_id: "source".into(),
                    host_client_id: "host".into(),
                    expires_at: None,
                },
                client_id: "source".into(),
                role: Role::Source,
                listen_host: address.to_string(),
                forward_host: "127.0.0.1".into(),
                private_companion: false,
                private_file_transfer_port: 0,
                ephemeral_file_port: false,
                reverse_file_target_port: 0,
                tcp_ports: Vec::new(),
                udp_ports: Vec::new(),
                reverse_file_transfer: true,
            },
            true,
            DESKTOP_FILE_RECEIVE_PORT,
        );
        let session = TunnelSession::start(cfg, Some(cancelled)).map_err(|e| {
            if e == "cancelled" || cancelled.load(std::sync::atomic::Ordering::Acquire) {
                Failure::Cancelled
            } else {
                Failure::Negotiation
            }
        })?;
        Ok(Self { address, session })
    }

    pub(super) fn address(&self) -> Ipv4Addr {
        self.address
    }

    pub(super) fn is_live(&self) -> bool {
        self.session.alive()
    }

    pub(super) fn file_route(&self) -> Option<FileRoute> {
        self.session.alive().then(|| FileRoute {
            port: self.session.file_transfer_local_port(),
            can_receive: self.session.supports_reverse_file_transfer(),
        })
    }
}
