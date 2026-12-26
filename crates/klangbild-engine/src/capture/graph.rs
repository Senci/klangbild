//! The registry inventory and the rules for which node a selection means.
//! Pure data, so source policy is testable without a PipeWire daemon.

use std::collections::BTreeMap;

use klangbild_core::{SourceId, SourceInfo, SourceKind};

/// Prefix of every node Klangbild creates; those are never offered as sources.
pub(crate) const OWN_PREFIX: &str = "klangbild";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Node {
    /// `object.serial`: identifies this instance of the node.
    pub serial: u64,
    pub kinds: &'static [SourceKind],
    /// `node.name`: stable across replugging for devices.
    pub name: String,
    pub description: Option<String>,
    pub app_name: Option<String>,
    pub media_name: Option<String>,
    /// Number of output ports the node says it has; 0 until known.
    pub outputs: u32,
}

/// Which source kinds a node offers; `None` for anything else, including
/// internal plumbing and our own streams.
pub(crate) fn classify(
    media_class: &str,
    name: &str,
    link_group: bool,
) -> Option<&'static [SourceKind]> {
    if name.starts_with(OWN_PREFIX) {
        return None;
    }
    match media_class {
        "Audio/Sink" | "Audio/Sink/Virtual" => Some(&[SourceKind::Output]),
        "Audio/Source" | "Audio/Source/Virtual" => Some(&[SourceKind::Input]),
        "Audio/Duplex" => Some(&[SourceKind::Output, SourceKind::Input]),
        // Streams in a link group are the internal halves of loopbacks and filters.
        "Stream/Output/Audio" if !link_group => Some(&[SourceKind::Application]),
        _ => None,
    }
}

impl Node {
    pub fn label(&self, kind: SourceKind) -> String {
        if kind == SourceKind::Application {
            let app = self
                .app_name
                .as_ref()
                .or(self.description.as_ref())
                .unwrap_or(&self.name);
            match &self.media_name {
                Some(media) if media != app => format!("{app}: {media}"),
                _ => app.clone(),
            }
        } else {
            self.description
                .clone()
                .unwrap_or_else(|| self.name.clone())
        }
    }

    pub fn id(&self, kind: SourceKind) -> SourceId {
        let prefix = match kind {
            SourceKind::Output => "output",
            SourceKind::Input => "input",
            SourceKind::Application => "app",
        };
        SourceId(format!("{prefix}:{}", self.serial))
    }
}

/// What the user asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Intent {
    #[default]
    Idle,
    DefaultOutput,
    Pinned {
        kind: SourceKind,
        serial: u64,
        name: String,
        label: String,
    },
}

#[derive(Debug, PartialEq)]
pub(crate) enum Resolution {
    /// Capture this node (global id, kind).
    Target(u32, SourceKind),
    /// What was asked for is not there; nothing else will be used instead.
    Missing(String),
}

#[derive(Default)]
pub(crate) struct Graph {
    /// By registry global id.
    pub nodes: BTreeMap<u32, Node>,
    /// Link global id to (output node, input node).
    pub links: BTreeMap<u32, (u32, u32)>,
    /// Output port global id to (node, `audio.channel`).
    pub ports: BTreeMap<u32, (u32, String)>,
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Linked {
    /// Not all channels are linked yet.
    Pending,
    Verified,
    /// Something other than the target feeds the stream.
    Foreign,
}

impl Graph {
    pub fn remove(&mut self, id: u32) -> bool {
        let node = self.nodes.remove(&id).is_some();
        let link = self.links.remove(&id).is_some();
        let port = self.ports.remove(&id).is_some();
        node || link || port
    }

    /// The channel count to capture from a node, taken from the ports that feed
    /// us (a sink's monitor ports, otherwise its outputs). `None` until all
    /// ports are known; `Err` with the channel count unless mono or FL/FR.
    pub fn layout(&self, node: u32) -> Option<Result<u32, usize>> {
        let expected = self.nodes.get(&node)?.outputs as usize;
        let channels: Vec<&str> = self
            .ports
            .values()
            .filter(|(owner, _)| *owner == node)
            .map(|(_, channel)| channel.as_str())
            .collect();
        if expected == 0 || channels.len() < expected {
            return None;
        }
        let mut distinct = channels;
        distinct.sort_unstable();
        distinct.dedup();
        Some(match distinct[..] {
            ["MONO"] => Ok(1),
            ["FL", "FR"] => Ok(2),
            _ => Err(distinct.len()),
        })
    }

    pub fn sources(&self) -> Vec<SourceInfo> {
        let mut sources: Vec<SourceInfo> = self
            .nodes
            .values()
            .flat_map(|node| {
                node.kinds.iter().map(|&kind| SourceInfo {
                    id: node.id(kind),
                    kind,
                    label: node.label(kind),
                    is_default: match kind {
                        SourceKind::Output => self.default_sink.as_ref() == Some(&node.name),
                        SourceKind::Input => self.default_source.as_ref() == Some(&node.name),
                        SourceKind::Application => false,
                    },
                })
            })
            .collect();
        sources.sort_by_key(|s| (s.kind as u8, !s.is_default, s.label.clone(), s.id.0.clone()));
        sources
    }

    /// The pinned intent for a source id from [`Self::sources`].
    pub fn pin(&self, id: &SourceId) -> Option<Intent> {
        self.nodes.values().find_map(|node| {
            node.kinds
                .iter()
                .find(|&&kind| node.id(kind) == *id)
                .map(|&kind| Intent::Pinned {
                    kind,
                    serial: node.serial,
                    name: node.name.clone(),
                    label: node.label(kind),
                })
        })
    }

    /// `None` when nothing is selected.
    pub fn resolve(&self, intent: &Intent) -> Option<Resolution> {
        let of_kind = |kind| {
            self.nodes
                .iter()
                .filter(move |(_, n)| n.kinds.contains(&kind))
        };
        match intent {
            Intent::Idle => None,
            Intent::DefaultOutput => {
                let target = self
                    .default_sink
                    .as_ref()
                    .and_then(|name| of_kind(SourceKind::Output).find(|(_, n)| n.name == *name));
                Some(match target {
                    Some((&id, _)) => Resolution::Target(id, SourceKind::Output),
                    None => Resolution::Missing("Default output".into()),
                })
            }
            Intent::Pinned {
                kind,
                serial,
                name,
                label,
            } => {
                let same = of_kind(*kind).find(|(_, n)| n.serial == *serial);
                // A replugged device has a new serial but the same node name.
                // Application streams are gone for good.
                let replugged = || {
                    let mut named = of_kind(*kind).filter(|(_, n)| n.name == *name);
                    let first = named.next()?;
                    (*kind != SourceKind::Application && named.next().is_none()).then_some(first)
                };
                Some(match same.or_else(replugged) {
                    Some((&id, _)) => Resolution::Target(id, *kind),
                    None => Resolution::Missing(label.clone()),
                })
            }
        }
    }

    /// Checks that only `target` feeds our stream node, on enough links.
    pub fn linked(&self, stream: u32, target: u32, channels: usize) -> Linked {
        let mut links = 0;
        for &(output, input) in self.links.values() {
            if input == stream {
                if output != target {
                    return Linked::Foreign;
                }
                links += 1;
            }
        }
        if links >= channels.max(1) {
            Linked::Verified
        } else {
            Linked::Pending
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(serial: u64, class: &str, name: &str) -> Node {
        Node {
            serial,
            kinds: classify(class, name, false).unwrap(),
            name: name.into(),
            description: None,
            app_name: None,
            media_name: None,
            outputs: 0,
        }
    }

    #[test]
    fn layout_waits_for_all_ports_and_rejects_surround() {
        let mut graph = Graph::default();
        graph.nodes.insert(1, node(10, "Audio/Sink", "s"));
        assert_eq!(graph.layout(1), None);
        graph.nodes.get_mut(&1).unwrap().outputs = 2;
        graph.ports.insert(20, (1, "FR".into()));
        assert_eq!(graph.layout(1), None, "one port is still missing");
        graph.ports.insert(21, (1, "FL".into()));
        assert_eq!(graph.layout(1), Some(Ok(2)));

        graph.nodes.get_mut(&1).unwrap().outputs = 3;
        graph.ports.insert(22, (1, "LFE".into()));
        assert_eq!(graph.layout(1), Some(Err(3)));

        graph.ports.retain(|_, (_, c)| c == "FL");
        graph.nodes.get_mut(&1).unwrap().outputs = 1;
        assert_eq!(graph.layout(1), Some(Err(1)), "a lone FL is not mono");
        graph.ports.insert(21, (1, "MONO".into()));
        assert_eq!(graph.layout(1), Some(Ok(1)));
    }

    #[test]
    fn pinned_sources_are_never_substituted() {
        let mut graph = Graph::default();
        graph.nodes.insert(1, node(10, "Audio/Source", "usb_mic"));
        graph
            .nodes
            .insert(2, node(11, "Audio/Source", "webcam_mic"));
        graph
            .nodes
            .insert(3, node(12, "Stream/Output/Audio", "player"));
        graph.default_source = Some("usb_mic".into());
        let mic = graph.pin(&SourceId("input:10".into())).unwrap();
        let app = graph.pin(&SourceId("app:12".into())).unwrap();

        graph.remove(1);
        graph.remove(3);
        assert_eq!(
            graph.resolve(&mic),
            Some(Resolution::Missing("usb_mic".into()))
        );

        // The same device returns: reconnect. A new player instance: do not.
        graph.nodes.insert(4, node(13, "Audio/Source", "usb_mic"));
        graph
            .nodes
            .insert(5, node(14, "Stream/Output/Audio", "player"));
        assert_eq!(
            graph.resolve(&mic),
            Some(Resolution::Target(4, SourceKind::Input))
        );
        assert_eq!(
            graph.resolve(&app),
            Some(Resolution::Missing("player".into()))
        );

        // Two devices with that name are ambiguous.
        graph.nodes.insert(6, node(15, "Audio/Source", "usb_mic"));
        assert_eq!(
            graph.resolve(&mic),
            Some(Resolution::Missing("usb_mic".into()))
        );
    }

    #[test]
    fn default_output_follows_the_default() {
        let mut graph = Graph::default();
        graph.nodes.insert(1, node(10, "Audio/Sink", "speakers"));
        graph.nodes.insert(2, node(11, "Audio/Sink", "headset"));
        graph.default_sink = Some("speakers".into());
        assert_eq!(
            graph.resolve(&Intent::DefaultOutput),
            Some(Resolution::Target(1, SourceKind::Output))
        );
        graph.default_sink = Some("headset".into());
        assert_eq!(
            graph.resolve(&Intent::DefaultOutput),
            Some(Resolution::Target(2, SourceKind::Output))
        );
        assert!(graph.sources()[0].is_default);
        graph.remove(2);
        assert_eq!(
            graph.resolve(&Intent::DefaultOutput),
            Some(Resolution::Missing("Default output".into()))
        );
    }

    #[test]
    fn hides_internal_nodes_and_rejects_foreign_links() {
        assert_eq!(classify("Stream/Output/Audio", "loop.out", true), None);
        assert_eq!(classify("Stream/Output/Audio", "klangbild.x", false), None);
        assert_eq!(classify("Stream/Input/Audio", "recorder", false), None);

        let mut graph = Graph::default();
        graph.links.insert(1, (7, 9));
        assert_eq!(graph.linked(9, 7, 2), Linked::Pending);
        graph.links.insert(2, (7, 9));
        assert_eq!(graph.linked(9, 7, 2), Linked::Verified);
        graph.links.insert(3, (8, 9));
        assert_eq!(graph.linked(9, 7, 2), Linked::Foreign);
    }
}
