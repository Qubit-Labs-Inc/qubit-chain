//! Operator pins for authenticated gossip only. Never translate block signers,
//! account addresses, registry lookups or evidence through this table.
use std::collections::{HashMap, HashSet};
use std::path::Path;

use qubit_core::{registry::ValidatorKey, ValidatorKeyMaterial};
use qubit_crypto::DsaPublicKey;
use qubit_network::{NodeId, NodeIdentity};

#[derive(Default)]
pub struct PeerBindings(HashMap<NodeId, NodeId>);

impl PeerBindings {
    pub fn load(path: Option<&Path>) -> Result<Self, String> {
        match path {
            None => Ok(Self::default()),
            Some(path) => Self::parse(
                &std::fs::read_to_string(path)
                    .map_err(|e| format!("read peer bindings {}: {e}", path.display()))?,
            ),
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        let mut pins = HashMap::new();
        let mut targets = HashSet::new();
        for (i, line) in text.lines().enumerate() {
            let mut fields = line
                .split('#')
                .next()
                .unwrap_or_default()
                .split_whitespace();
            let Some(source) = fields.next() else {
                continue;
            };
            let invalid = || format!("invalid or conflicting peer binding on line {}", i + 1);
            let source: NodeId = source.parse().map_err(|_| invalid())?;
            let target: NodeId = fields
                .next()
                .ok_or_else(invalid)?
                .parse()
                .map_err(|_| invalid())?;
            if fields.next().is_some()
                || source == target
                || targets.contains(&source)
                || pins.contains_key(&target)
                || !targets.insert(target)
                || pins.insert(source, target).is_some()
            {
                return Err(invalid());
            }
        }
        if pins.is_empty() {
            return Err("empty peer bindings".into());
        }
        Ok(Self(pins))
    }

    pub fn resolve(&self, key: &ValidatorKey) -> NodeId {
        let id = NodeId::from_public_key(&DsaPublicKey(*key));
        self.0.get(&id).copied().unwrap_or(id)
    }

    pub fn local(
        &self,
        authority: &DsaPublicKey,
        peer: Option<&ValidatorKeyMaterial>,
        staged: Option<&DsaPublicKey>,
    ) -> Result<Option<NodeIdentity>, String> {
        let id = NodeId::from_public_key(authority);
        let is_target = |id| self.0.values().any(|p| *p == id);
        if is_target(id) || staged.is_some_and(|key| is_target(NodeId::from_public_key(key))) {
            return Err("a transport pin reuses a local authority or consensus key".into());
        }
        match (self.0.get(&id), peer) {
            (None, None) => Ok(None),
            (Some(expected), Some(key))
                if *expected == NodeId::from_public_key(&key.dsa.public) =>
            {
                Ok(Some(NodeIdentity::from_seed(key.dsa.seed())))
            }
            _ => Err("local peer pin requires a matching --peer-key-file".into()),
        }
    }

    // An unpinned authority may join after startup. Never credit a single
    // connection to two authorities, even across an epoch transition.
    pub fn senders(&self, keys: &[ValidatorKey]) -> HashSet<NodeId> {
        let mut ids = HashSet::new();
        let mut ambiguous = HashSet::new();
        for key in keys {
            let id = self.resolve(key);
            if !ids.insert(id) {
                ambiguous.insert(id);
            }
        }
        ids.retain(|id| !ambiguous.contains(id));
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ambiguous_pins_in_either_order() {
        let [a, b, c] = [1, 2, 3].map(|v| NodeId::from_bytes([v; 32]));
        for bad in [
            "".into(),
            "# only".into(),
            format!("{a} junk"),
            format!("{a} {b} extra"),
            format!("{a} {a}"),
            format!("{a} {b}\n{a} {c}"),
            format!("{a} {b}\n{c} {b}"),
            format!("{a} {b}\n{b} {c}"),
            format!("{b} {c}\n{a} {b}"),
        ] {
            assert!(PeerBindings::parse(&bad).is_err());
        }
    }

    #[test]
    fn independent_transport_requires_matching_key_and_pin() {
        let [auth, peer, other] = [0, 1, 2].map(ValidatorKeyMaterial::dev_derived);
        let pk = &auth.dsa.public;
        let legacy = NodeId::from_public_key(pk);
        let target = NodeId::from_public_key(&peer.dsa.public);
        let pins = PeerBindings::parse(&format!("{legacy} {target} # operator pin")).unwrap();
        assert!(pins.local(pk, None, None).is_err());
        assert!(pins.local(pk, Some(&other), None).is_err());
        assert!(pins.local(pk, Some(&peer), Some(&peer.dsa.public)).is_err());
        assert!(pins.local(&peer.dsa.public, None, None).is_err());
        assert!(PeerBindings::default()
            .local(pk, Some(&peer), None)
            .is_err());
        assert!(PeerBindings::default()
            .local(pk, None, None)
            .unwrap()
            .is_none());
        assert_eq!(
            pins.local(pk, Some(&peer), None)
                .unwrap()
                .unwrap()
                .node_id(),
            target
        );
        let normal = pins.senders(&[pk.0, other.dsa.public.0]);
        assert!(normal.contains(&target));
        assert!(!normal.contains(&legacy));
        assert!(normal.contains(&NodeId::from_public_key(&other.dsa.public)));
        assert!(pins.senders(&[pk.0, peer.dsa.public.0]).is_empty());
    }
}
