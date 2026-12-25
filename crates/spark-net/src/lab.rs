//! A whole network inside one process: games host and join by port number as they would over UDP, but the packets go
//! through a [`LoopbackNet`] (with its [`LinkConditioner`]). `spark test` runs several instances of a game on one
//! `NetLab`, so multiplayer scenarios run without sockets, firewalls or free ports.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::transport::{LinkConditioner, LoopbackNet, PeerId, Transport};
use crate::{HostConfig, Links, Net};

/// The in-process network: who hosts on which port.
#[derive(Clone)]
pub struct NetLab {
    net: LoopbackNet,
    hosts: Arc<Mutex<BTreeMap<u16, PeerId>>>,
}

impl NetLab {
    pub fn new(conditioner: LinkConditioner) -> Self {
        Self { net: LoopbackNet::new(conditioner), hosts: Arc::new(Mutex::new(BTreeMap::new())) }
    }

    /// The loopback network under the lab (to cut links in a test).
    pub fn loopback(&self) -> &LoopbackNet {
        &self.net
    }

    /// The lab's network runs on virtual time from now ([`LoopbackNet::pause_clock`]): packets arrive when
    /// [`NetLab::advance`] passes their due time. `spark test` calls it so `-- latency: 100` is a whole number of
    /// frames (6 at 60 Hz) instead of wall-clock time, and the same run gives the same frame.
    pub fn pause_clock(&self) {
        self.net.pause_clock();
    }

    /// Moves the virtual clock of the lab forward by `d`, one frame's worth at a time in `spark test`
    /// ([`LoopbackNet::advance`]). Nothing happens while the clock is real time.
    pub fn advance(&self, d: Duration) {
        self.net.advance(d);
    }

    /// Hosting on `cfg.port` of the lab. Port 0 takes the first free port from 7777.
    pub fn host(&self, mut cfg: HostConfig) -> Result<Net, String> {
        let mut hosts = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        // A host that closed (its endpoint was dropped) gave its port back.
        hosts.retain(|_, id| self.net.is_open(*id));
        if cfg.port == 0 {
            cfg.port = (7777..=u16::MAX).find(|p| !hosts.contains_key(p)).ok_or("no free port")?;
        }
        if hosts.contains_key(&cfg.port) {
            return Err(format!("port {} is already in use", cfg.port));
        }
        let end = self.net.endpoint();
        let id = end.id();
        let port = cfg.port;
        let net = Net::host_on(Box::new(end), cfg, port)?;
        hosts.insert(port, id);
        Ok(net)
    }

    /// Joining `addr` (`"127.0.0.1:7777"`, `"localhost:7777"` or `"7777"`): only the port matters in the lab. Nobody
    /// hosting there is the same error as an unreachable host: the join fails with `Leave(HOST, ...)`.
    pub fn join(&self, addr: &str, game: &str, password: Option<&str>) -> Result<Net, String> {
        let port: u16 = addr
            .rsplit(':')
            .next()
            .and_then(|p| p.trim().parse().ok())
            .ok_or_else(|| format!("'{addr}' has no port (host:port, e.g. 127.0.0.1:7777)"))?;
        let (first, server) = self.dial(port)?;
        Ok(Net::join_on(first, server, game, password, port, Some(Box::new(LabLinks { lab: self.clone(), port }))))
    }

    fn dial(&self, port: u16) -> Result<(Box<dyn Transport>, PeerId), String> {
        let host = self.hosts.lock().unwrap_or_else(|e| e.into_inner()).get(&port).copied().filter(|id| self.net.is_open(*id));
        let end = self.net.endpoint();
        let Some(host) = host else {
            // No one there: a link that never answers, like UDP to a closed port; the join times out.
            return Ok((Box::new(end), PeerId::MAX));
        };
        self.net.connect_ids(end.id(), host);
        Ok((Box::new(end), host))
    }
}

struct LabLinks {
    lab: NetLab,
    port: u16,
}

impl Links for LabLinks {
    fn dial(&mut self) -> Result<(Box<dyn Transport>, PeerId), String> {
        self.lab.dial(self.port)
    }

    fn aim(&mut self, addr: &str, _: Option<&str>) -> Result<(), String> {
        self.port = addr.rsplit(':').next().and_then(|p| p.parse().ok()).ok_or_else(|| format!("'{addr}' has no port"))?;
        Ok(())
    }

    fn listen(&mut self, _: u32, _: bool) -> Result<(Box<dyn Transport>, u16), String> {
        let mut hosts = self.lab.hosts.lock().unwrap_or_else(|e| e.into_inner());
        hosts.retain(|_, id| self.lab.net.is_open(*id));
        let port = (49152..=u16::MAX).find(|p| !hosts.contains_key(p)).ok_or("no free port")?;
        let end = self.lab.net.endpoint();
        hosts.insert(port, end.id());
        Ok((Box::new(end), port))
    }
}
