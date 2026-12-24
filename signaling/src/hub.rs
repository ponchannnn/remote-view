//! 接続中クライアントとセッションの表。通信はせず、宛先の送信キューに積むだけ。

use std::collections::HashMap;

use remote_view_protocol::{ErrorCode, Role, SenderInfo, SignalingMessage};
use tokio::sync::mpsc;
use uuid::Uuid;

/// 溢れたら相手が受信できていないとみなして切断する。
const QUEUE_LEN: usize = 256;

pub type ConnId = u64;

struct Client {
    role: Role,
    id: String,
    name: Option<String>,
    // 破棄すると、接続側のタスクが残りを送信してから切断する。
    queue: mpsc::Sender<SignalingMessage>,
}

struct Session {
    sender: ConnId,
    receiver: ConnId,
}

#[derive(Default)]
pub struct Hub {
    last_conn: ConnId,
    clients: HashMap<ConnId, Client>,
    sessions: HashMap<String, Session>,
    stalled: Vec<ConnId>,
}

impl Hub {
    pub fn register(
        &mut self,
        role: Role,
        id: String,
        name: Option<String>,
    ) -> (ConnId, mpsc::Receiver<SignalingMessage>) {
        // 回線断後に残った古い接続より、新しい接続を優先する。
        if role == Role::Sender {
            if let Some(old) = self.find_sender(&id) {
                self.remove(old);
            }
        }

        self.last_conn += 1;
        let conn = self.last_conn;
        let (queue, outgoing) = mpsc::channel(QUEUE_LEN);
        self.clients.insert(
            conn,
            Client {
                role,
                id: id.clone(),
                name,
                queue,
            },
        );

        self.send(conn, SignalingMessage::Registered { id });
        match role {
            Role::Sender => self.broadcast_sender_list(),
            Role::Receiver => self.send(conn, self.sender_list()),
        }
        self.drop_stalled();
        (conn, outgoing)
    }

    /// 既に外されている場合は何もしない。
    pub fn unregister(&mut self, conn: ConnId) {
        self.remove(conn);
        self.drop_stalled();
    }

    pub fn handle(&mut self, from: ConnId, message: SignalingMessage) {
        let Some(role) = self.clients.get(&from).map(|c| c.role) else {
            return;
        };
        match (role, message) {
            (Role::Receiver, SignalingMessage::ConnectRequest { sender_id, .. }) => {
                self.connect(from, sender_id);
            }
            (Role::Sender, message @ SignalingMessage::Offer { .. })
            | (Role::Receiver, message @ SignalingMessage::Answer { .. })
            | (_, message @ SignalingMessage::IceCandidate { .. })
            | (_, message @ SignalingMessage::SessionClosed { .. }) => self.relay(from, message),
            _ => self.send_error(
                from,
                ErrorCode::BadMessage,
                "message not allowed for this role",
                None,
            ),
        }
        self.drop_stalled();
    }

    fn connect(&mut self, receiver: ConnId, sender_id: String) {
        let Some(sender) = self.find_sender(&sender_id) else {
            self.send_error(
                receiver,
                ErrorCode::SenderNotFound,
                "sender is offline",
                None,
            );
            return;
        };
        let session_id = Uuid::new_v4().to_string();
        let viewer = self.clients.get(&receiver).map(|c| c.id.as_str());
        tracing::info!("session {session_id}: {viewer:?} -> {sender_id:?}");
        self.sessions
            .insert(session_id.clone(), Session { sender, receiver });
        self.send(
            sender,
            SignalingMessage::ConnectRequest {
                sender_id,
                session_id: Some(session_id),
            },
        );
    }

    fn relay(&mut self, from: ConnId, message: SignalingMessage) {
        let (SignalingMessage::Offer { session_id, .. }
        | SignalingMessage::Answer { session_id, .. }
        | SignalingMessage::IceCandidate { session_id, .. }
        | SignalingMessage::SessionClosed { session_id, .. }) = &message
        else {
            return;
        };

        let peer = match self.sessions.get(session_id) {
            Some(s) if s.sender == from => s.receiver,
            Some(s) if s.receiver == from => s.sender,
            // 当事者以外には、セッションの存在自体を知らせない。
            _ => {
                let session_id = session_id.clone();
                self.send_error(
                    from,
                    ErrorCode::SessionNotFound,
                    "unknown session",
                    Some(session_id),
                );
                return;
            }
        };
        if matches!(message, SignalingMessage::SessionClosed { .. }) {
            self.sessions.remove(session_id);
        }
        self.send(peer, message);
    }

    fn remove(&mut self, conn: ConnId) {
        let Some(client) = self.clients.remove(&conn) else {
            return;
        };

        let mut closed = Vec::new();
        self.sessions.retain(|id, s| {
            let peer = match conn {
                c if c == s.sender => s.receiver,
                c if c == s.receiver => s.sender,
                _ => return true,
            };
            closed.push((peer, id.clone()));
            false
        });
        for (peer, session_id) in closed {
            self.send(
                peer,
                SignalingMessage::SessionClosed {
                    session_id,
                    reason: Some("peer disconnected".into()),
                },
            );
        }

        if client.role == Role::Sender {
            self.broadcast_sender_list();
        }
    }

    fn drop_stalled(&mut self) {
        while let Some(conn) = self.stalled.pop() {
            self.remove(conn);
        }
    }

    fn find_sender(&self, id: &str) -> Option<ConnId> {
        self.clients
            .iter()
            .find(|(_, c)| c.role == Role::Sender && c.id == id)
            .map(|(conn, _)| *conn)
    }

    fn sender_list(&self) -> SignalingMessage {
        let mut senders: Vec<_> = self
            .clients
            .values()
            .filter(|c| c.role == Role::Sender)
            .map(|c| SenderInfo {
                id: c.id.clone(),
                name: c.name.clone(),
            })
            .collect();
        senders.sort_by(|a, b| a.id.cmp(&b.id));
        SignalingMessage::SenderList { senders }
    }

    fn broadcast_sender_list(&mut self) {
        let list = self.sender_list();
        let receivers: Vec<_> = self
            .clients
            .iter()
            .filter(|(_, c)| c.role == Role::Receiver)
            .map(|(conn, _)| *conn)
            .collect();
        for conn in receivers {
            self.send(conn, list.clone());
        }
    }

    fn send_error(
        &mut self,
        to: ConnId,
        code: ErrorCode,
        message: &str,
        session_id: Option<String>,
    ) {
        self.send(
            to,
            SignalingMessage::Error {
                code,
                message: message.into(),
                session_id,
            },
        );
    }

    fn send(&mut self, to: ConnId, message: SignalingMessage) {
        if let Some(client) = self.clients.get(&to) {
            if client.queue.try_send(message).is_err() {
                self.stalled.push(to);
            }
        }
    }
}
