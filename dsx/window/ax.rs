//! What a task window's tree says to macOS' accessibility clients (VoiceOver, an agent that
//! drives the desktop) about each guest accessibility node: its role, its value, what can be
//! done to it, and what a change of the tree is announced as.
//!
//! The provider of the window host on macOS asks these questions; the answers are plain values,
//! so they are tested on every host. The names are macOS' own (NSAccessibilityConstants.h). It
//! is the same tree UI Automation reads on Windows ([`crate::ui_automation`]), with the same
//! actions.

use crate::accessibility::{
    ActionRequest, Announcement, Changes, LiveRegion, Node, NodeAction, Role, Tree,
};
use crate::tree_watch::PendingChanges;
use crate::ui_automation::{list_scroll, row_at_percent};

/// A node's role, and its subrole where the role alone does not say what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AxRole {
    pub role: &'static str,
    pub subrole: Option<&'static str>,
}

/// The accessibility role of a node its guest calls `role`. A window of the guest that is a
/// dialog is a group with the dialog's subrole: it is drawn inside its task's window.
pub fn role_of(node: &Node, role: Role) -> AxRole {
    if node.window.as_ref().is_some_and(|window| window.modal) {
        return AxRole {
            role: "AXGroup",
            subrole: Some("AXApplicationDialog"),
        };
    }
    let (role, subrole) = match role {
        Role::Button => ("AXButton", None),
        Role::Switch => ("AXCheckBox", Some("AXSwitch")),
        Role::CheckBox => ("AXCheckBox", None),
        Role::RadioButton => ("AXRadioButton", None),
        Role::Edit if node.states.password => ("AXTextField", Some("AXSecureTextField")),
        Role::Edit => ("AXTextField", None),
        Role::Text => ("AXStaticText", None),
        Role::Heading => ("AXHeading", None),
        Role::Image => ("AXImage", None),
        Role::List => ("AXList", None),
        Role::ListItem => ("AXCell", None),
        Role::Grid => ("AXGrid", None),
        Role::ScrollView => ("AXScrollArea", None),
        Role::Slider => ("AXSlider", None),
        Role::ProgressBar => ("AXProgressIndicator", None),
        Role::ComboBox => ("AXPopUpButton", None),
        Role::Tab => ("AXRadioButton", Some("AXTabButton")),
        Role::TabList => ("AXTabGroup", None),
        Role::Menu => ("AXMenu", None),
        Role::MenuItem => ("AXMenuItem", None),
        Role::Toolbar => ("AXToolbar", None),
        Role::Link => ("AXLink", None),
        Role::WebView => ("AXWebArea", None),
        Role::Group | Role::Unknown => ("AXGroup", None),
    };
    AxRole { role, subrole }
}

/// A node's value.
#[derive(Debug, Clone, PartialEq)]
pub enum AxValue {
    Text(String),
    Number(f64),
}

/// The value of a node called `name`: an editable node's text (hidden for a password), the text
/// of a node that only shows text, 1 or 0 for what is checked or chosen, a heading's level, and
/// the place of a slider or a progress bar.
pub fn value_of(node: &Node, role: Role, name: &str) -> Option<AxValue> {
    if let Some(text) = node.value() {
        return Some(AxValue::Text(text));
    }
    let on = |on: bool| Some(AxValue::Number(f64::from(u8::from(on))));
    match role {
        Role::RadioButton | Role::Tab => on(node.states.checked || node.states.selected),
        Role::Switch | Role::CheckBox => on(node.states.checked),
        _ if node.states.checkable => on(node.states.checked),
        Role::Text => Some(AxValue::Text(name.to_string())),
        Role::Heading => Some(AxValue::Number(f64::from(match node.heading_level {
            0 => 2,
            level => level.min(9),
        }))),
        _ => node
            .range
            .map(|range| AxValue::Number(f64::from(range.current))),
    }
}

/// The label of a node called `name`: nothing for one whose value is its name already, which a
/// screen reader would say twice.
pub fn label_of(role: Role, name: &str) -> Option<&str> {
    (role != Role::Text && !name.is_empty()).then_some(name)
}

/// What an accessibility client can ask of a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxAction {
    Press,
    /// Shows the node's menu: a long press in the guest.
    ShowMenu,
    Increment,
    Decrement,
    /// Scrolls the node's container so the node is on the screen.
    ShowOnScreen,
    SetValue,
    SetFocused,
    SetSelected,
    SetExpanded,
    SetSelectedText,
}

/// The guest's action that `action` is for `node`, if it can do it.
pub fn node_action(node: &Node, action: AxAction) -> Option<NodeAction> {
    let first =
        |wanted: &[NodeAction]| wanted.iter().copied().find(|action| node.supports(*action));
    match action {
        AxAction::Press => first(&[NodeAction::Click, NodeAction::Select]),
        AxAction::ShowMenu => first(&[NodeAction::LongClick]),
        AxAction::Increment | AxAction::Decrement => {
            node.range.and_then(|_| first(&[NodeAction::SetProgress]))
        }
        AxAction::ShowOnScreen => first(&[NodeAction::ShowOnScreen]),
        AxAction::SetValue if node.states.editable => first(&[NodeAction::SetText]),
        AxAction::SetValue if node.range.is_some() => first(&[NodeAction::SetProgress]),
        AxAction::SetValue if node.states.checkable => first(&[NodeAction::Click]),
        AxAction::SetValue => None,
        AxAction::SetFocused => first(&[NodeAction::Focus, NodeAction::AccessibilityFocus]),
        AxAction::SetSelected => first(&[NodeAction::Select]),
        AxAction::SetExpanded => first(&[NodeAction::Expand, NodeAction::Collapse]),
        AxAction::SetSelectedText if node.states.editable => first(&[NodeAction::SetSelection]),
        AxAction::SetSelectedText => None,
    }
}

/// Whether an expandable node is open; `None` for a node that does not open.
pub fn expanded(node: &Node) -> Option<bool> {
    if node.supports(NodeAction::Collapse) {
        Some(true)
    } else {
        node.supports(NodeAction::Expand).then_some(false)
    }
}

fn request(epoch: u32, node: &Node, action: NodeAction) -> ActionRequest {
    ActionRequest {
        epoch,
        node_id: node.id,
        action,
        ..ActionRequest::default()
    }
}

/// The request for `action` on `node`, for an action that takes nothing more.
pub fn perform(epoch: u32, node: &Node, action: AxAction) -> Option<ActionRequest> {
    let mut wanted = request(epoch, node, node_action(node, action)?);
    if let (AxAction::Increment | AxAction::Decrement, Some(range)) = (action, node.range) {
        // One twentieth of the range, the step a keyboard's arrow takes on a slider.
        let step = (range.max - range.min) / 20.0;
        let by = if action == AxAction::Increment {
            step
        } else {
            -step
        };
        wanted.progress = (range.current + by).clamp(range.min, range.max.max(range.min));
    }
    Some(wanted)
}

/// The request that gives `node` the value `value`: the text of an editable node, the place of a
/// slider, or whether a node that is checked is. `Ok(None)` when it has that value already, and
/// an error when it takes no such value.
pub fn set_value(
    epoch: u32,
    node: &Node,
    value: &AxValue,
) -> Result<Option<ActionRequest>, String> {
    let action =
        node_action(node, AxAction::SetValue).ok_or("the node takes no value".to_string())?;
    let mut wanted = request(epoch, node, action);
    match (action, value) {
        (NodeAction::SetText, AxValue::Text(text)) => wanted.text = text.clone(),
        (NodeAction::SetProgress, AxValue::Number(number)) => {
            let range = node.range.unwrap_or_default();
            wanted.progress = (*number as f32).clamp(range.min, range.max.max(range.min));
        }
        (NodeAction::Click, AxValue::Number(number)) => {
            if (*number != 0.0) == node.states.checked {
                return Ok(None);
            }
        }
        _ => return Err("the node takes a value of another kind".into()),
    }
    Ok(Some(wanted))
}

/// The request that opens (`open`) or closes `node`; `None` when it is so already or cannot be.
pub fn set_expanded(epoch: u32, node: &Node, open: bool) -> Option<ActionRequest> {
    if expanded(node)? == open {
        return None;
    }
    let action = if open {
        NodeAction::Expand
    } else {
        NodeAction::Collapse
    };
    Some(request(epoch, node, action))
}

/// The request that selects the `length` UTF-16 code units from `start` of an editable node's
/// text, or puts its cursor there.
pub fn set_selection(
    epoch: u32,
    node: &Node,
    (start, length): (usize, usize),
) -> Option<ActionRequest> {
    let action = node_action(node, AxAction::SetSelectedText)?;
    let units = node.text.encode_utf16().count();
    let start = start.min(units);
    let end = start.saturating_add(length).min(units);
    Some(ActionRequest {
        selection: (start as u32, end as u32),
        ..request(epoch, node, action)
    })
}

/// The scroll bar of a node that scrolls, which is how a client on macOS scrolls it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AxScrollBar {
    pub horizontal: bool,
    /// Where the node is scrolled to, 0 to 1; `None` for one that does not say.
    pub position: Option<f64>,
    /// Whether a client can put it at a place of its own.
    pub settable: bool,
}

/// The scroll bar of `node`, if it scrolls.
pub fn scroll_bar(tree: &Tree, node: &Node) -> Option<AxScrollBar> {
    let settable = node.supports(NodeAction::ScrollToPosition) && node.collection.is_some();
    let steps =
        node.supports(NodeAction::ScrollForward) || node.supports(NodeAction::ScrollBackward);
    if !settable && !steps {
        return None;
    }
    let horizontal = node
        .collection
        .is_some_and(|collection| collection.rows <= 1 && collection.columns > 1);
    Some(AxScrollBar {
        horizontal,
        position: list_scroll(tree, node).map(|(percent, _)| percent / 100.0),
        settable,
    })
}

/// The request that scrolls `node` a page on (`forward`) or back.
pub fn scroll_step(epoch: u32, node: &Node, forward: bool) -> Option<ActionRequest> {
    let action = if forward {
        NodeAction::ScrollForward
    } else {
        NodeAction::ScrollBackward
    };
    node.supports(action).then(|| request(epoch, node, action))
}

/// The request that scrolls `node`, a list or a grid, to `position` (0 to 1) of its items.
pub fn scroll_to(epoch: u32, tree: &Tree, node: &Node, position: f64) -> Option<ActionRequest> {
    let bar = scroll_bar(tree, node).filter(|bar| bar.settable)?;
    let collection = node.collection?;
    let at = |count: i32| row_at_percent(count, position * 100.0);
    Some(ActionRequest {
        position: if bar.horizontal {
            (0, at(collection.columns))
        } else {
            (at(collection.rows), 0)
        },
        ..request(epoch, node, NodeAction::ScrollToPosition)
    })
}

/// The line of `text` (UTF-16 code units), counted from 0, that holds position `at`.
pub fn line_at(text: &[u16], at: usize) -> usize {
    text[..at.min(text.len())]
        .iter()
        .filter(|unit| **unit == u16::from(b'\n'))
        .count()
}

/// Where line `line` of `text` starts and how long it is, its newline with it.
pub fn line_range(text: &[u16], line: usize) -> Option<(usize, usize)> {
    let mut start = 0;
    for _ in 0..line {
        start += text[start..]
            .iter()
            .position(|unit| *unit == u16::from(b'\n'))?
            + 1;
    }
    let length = text[start..]
        .iter()
        .position(|unit| *unit == u16::from(b'\n'))
        .map_or(text.len() - start, |at| at + 1);
    Some((start, length))
}

/// What is announced when the focus moves to a node.
pub const FOCUS: &str = "AXFocusedUIElementChanged";

/// What a change is announced on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AxTarget {
    /// The window's view, which the tree's top nodes are in.
    Window,
    Node(u32),
}

/// The notifications a batch of changes raises, each with the name macOS knows it by. `tree` is
/// the tree after it. The focus is announced only while the window has the keyboard
/// (`focused`). A batch that changes more than `most` nodes says that the window's layout
/// changed instead, which costs a client one read.
pub fn notices(
    tree: &Tree,
    (changes, before): &PendingChanges,
    focused: bool,
    most: usize,
) -> Vec<(AxTarget, &'static str)> {
    let mut notices = Vec::new();
    if changes.replaced || changes.roots_changed {
        notices.push((AxTarget::Window, "AXLayoutChanged"));
    }
    if let (Some(focus), true) = (changes.focus, focused) {
        notices.push((AxTarget::Node(focus), FOCUS));
    }
    if changes.replaced {
        return notices;
    }
    let mut rest = Vec::new();
    for id in &changes.children_changed {
        rest.push((AxTarget::Node(*id), "AXLayoutChanged"));
    }
    node_notices(tree, changes, before, &mut rest);
    if rest.len() > most {
        notices.push((AxTarget::Window, "AXLayoutChanged"));
    } else {
        notices.extend(rest);
    }
    notices
}

fn node_notices(
    tree: &Tree,
    changes: &Changes,
    before: &[(u32, String)],
    notices: &mut Vec<(AxTarget, &'static str)>,
) {
    let mut say = |id: u32, notice: &'static str| {
        let notice = (AxTarget::Node(id), notice);
        if !notices.contains(&notice) {
            notices.push(notice);
        }
    };
    for old in &changes.changed {
        let Some(new) = tree.node(old.id) else {
            continue;
        };
        if old.value() != new.value()
            || old.range != new.range
            || old.states.checked != new.states.checked
        {
            say(new.id, "AXValueChanged");
        }
        if new.states.editable && old.selection != new.selection {
            say(new.id, "AXSelectedTextChanged");
        }
        if old.states.selected != new.states.selected {
            // The selection is the container's, as macOS sees it.
            say(
                tree.collection_of(new.id)
                    .or_else(|| tree.parent(new.id))
                    .unwrap_or(new.id),
                "AXSelectedChildrenChanged",
            );
        }
        if old.bounds != new.bounds {
            say(new.id, "AXMoved");
        }
        // A node's name may come from the nodes inside it: the nearest ancestors whose name
        // changed with it say so too.
        let mut at = Some(new.id);
        while let Some(id) = at {
            let was = before
                .iter()
                .find(|(named, _)| *named == id)
                .map_or("", |(_, name)| name.as_str());
            if tree.name(id) == was {
                break;
            }
            say(id, "AXTitleChanged");
            at = tree.parent(id);
        }
    }
}

/// What a batch of changes has a screen reader say of itself: the text of each live region that
/// came or whose text changed. macOS reads no live region on its own, so it is announced.
pub fn live_texts(tree: &Tree, changes: &Changes) -> Vec<Announcement> {
    if changes.replaced {
        return Vec::new();
    }
    let changed = changes.changed.iter().filter_map(|old| {
        let new = tree.node(old.id)?;
        (old.text != new.text || old.description != new.description).then_some(new)
    });
    let added = changes.added.iter().filter_map(|id| tree.node(*id));
    changed
        .chain(added)
        .filter(|node| node.live_region != LiveRegion::Off)
        .map(|node| Announcement {
            text: tree.name(node.id),
            assertive: node.live_region == LiveRegion::Assertive,
            toast: false,
        })
        .filter(|announcement| !announcement.text.is_empty())
        .collect()
}

/// How urgently VoiceOver says `announcement` (`NSAccessibilityPriorityLevel`): an app's
/// assertive one breaks in, any other waits for what is being said.
pub fn priority(announcement: &Announcement) -> isize {
    if announcement.assertive {
        90
    } else {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accessibility::{
        Collection, CollectionItem, NodeRange, NodeStates, NodeWindow, TreeUpdate,
    };

    fn node(id: u32) -> Node {
        Node {
            id,
            ..Node::default()
        }
    }

    fn tree(nodes: Vec<Node>) -> Tree {
        let mut tree = Tree::new();
        tree.apply(TreeUpdate {
            epoch: 1,
            full: true,
            roots: vec![nodes[0].id],
            nodes,
            ..TreeUpdate::default()
        })
        .expect("a well-formed tree");
        tree
    }

    #[test]
    fn fr45_roles_are_the_ones_a_mac_client_knows() {
        let plain = node(1);
        assert_eq!(role_of(&plain, Role::Button).role, "AXButton");
        assert_eq!(role_of(&plain, Role::Switch).subrole, Some("AXSwitch"));
        assert_eq!(role_of(&plain, Role::Edit).subrole, None);
        let password = Node {
            states: NodeStates {
                editable: true,
                password: true,
                ..NodeStates::default()
            },
            ..node(1)
        };
        assert_eq!(
            role_of(&password, Role::Edit).subrole,
            Some("AXSecureTextField")
        );
        let dialog = Node {
            window: Some(NodeWindow {
                modal: true,
                ..NodeWindow::default()
            }),
            ..node(1)
        };
        assert_eq!(
            role_of(&dialog, Role::Group).subrole,
            Some("AXApplicationDialog")
        );
    }

    #[test]
    fn fr45_a_text_is_its_value_and_a_buttons_name_its_label() {
        let text = node(1);
        assert_eq!(
            value_of(&text, Role::Text, "Wi-Fi"),
            Some(AxValue::Text("Wi-Fi".into()))
        );
        assert_eq!(label_of(Role::Text, "Wi-Fi"), None);
        assert_eq!(value_of(&text, Role::Button, "OK"), None);
        assert_eq!(label_of(Role::Button, "OK"), Some("OK"));
        let mut password = node(2);
        password.states.editable = true;
        password.states.password = true;
        password.text = "abc".into();
        assert_eq!(
            value_of(&password, Role::Edit, ""),
            Some(AxValue::Text("\u{2022}\u{2022}\u{2022}".into()))
        );
    }

    #[test]
    fn fr45_the_actions_of_a_node_are_the_guests() {
        let mut row = node(3);
        assert_eq!(perform(1, &row, AxAction::Press), None);
        row.actions = vec![
            NodeAction::Click,
            NodeAction::LongClick,
            NodeAction::ShowOnScreen,
        ];
        let press = perform(1, &row, AxAction::Press).unwrap();
        assert_eq!((press.epoch, press.node_id), (1, 3));
        assert_eq!(press.action, NodeAction::Click);
        assert_eq!(
            perform(1, &row, AxAction::ShowMenu).unwrap().action,
            NodeAction::LongClick
        );
        assert_eq!(
            perform(1, &row, AxAction::ShowOnScreen).unwrap().action,
            NodeAction::ShowOnScreen
        );
        assert_eq!(perform(1, &row, AxAction::Increment), None);
    }

    #[test]
    fn fr45_a_value_is_set_as_the_node_takes_it() {
        let mut edit = node(1);
        edit.states.editable = true;
        edit.actions = vec![NodeAction::SetText];
        let set = set_value(1, &edit, &AxValue::Text("hello".into()))
            .unwrap()
            .unwrap();
        assert_eq!(
            (set.action, set.text.as_str()),
            (NodeAction::SetText, "hello")
        );
        assert!(set_value(1, &edit, &AxValue::Number(1.0)).is_err());

        let mut slider = node(2);
        slider.range = Some(NodeRange {
            min: 0.0,
            max: 10.0,
            current: 4.0,
        });
        slider.actions = vec![NodeAction::SetProgress];
        let set = set_value(1, &slider, &AxValue::Number(25.0))
            .unwrap()
            .unwrap();
        assert_eq!(set.progress, 10.0);
        assert_eq!(
            perform(1, &slider, AxAction::Increment).unwrap().progress,
            4.5
        );

        let mut check = node(3);
        check.states.checkable = true;
        check.states.checked = true;
        check.actions = vec![NodeAction::Click];
        assert_eq!(set_value(1, &check, &AxValue::Number(1.0)), Ok(None));
        assert!(set_value(1, &check, &AxValue::Number(0.0))
            .unwrap()
            .is_some());
    }

    #[test]
    fn fr45_a_list_scrolls_by_its_scroll_bar() {
        let item = |id: u32, row: i32| Node {
            collection_item: Some(CollectionItem {
                row,
                ..CollectionItem::default()
            }),
            ..node(id)
        };
        let list = Node {
            children: vec![2, 3],
            collection: Some(Collection {
                rows: 41,
                columns: 1,
                hierarchical: false,
            }),
            actions: vec![NodeAction::ScrollForward, NodeAction::ScrollToPosition],
            ..node(1)
        };
        let tree = tree(vec![list, item(2, 0), item(3, 1)]);
        let list = tree.node(1).unwrap();
        let bar = scroll_bar(&tree, list).unwrap();
        assert_eq!(bar.position, Some(0.0));
        assert!(bar.settable && !bar.horizontal);
        assert_eq!(scroll_to(1, &tree, list, 0.5).unwrap().position, (20, 0));
        assert!(scroll_step(1, list, true).is_some());
        assert!(scroll_step(1, list, false).is_none());
        assert_eq!(scroll_bar(&tree, tree.node(2).unwrap()), None);
    }

    #[test]
    fn fr45_lines_and_selections_count_as_the_guest_does() {
        let text: Vec<u16> = "ab\ncd".encode_utf16().collect();
        assert_eq!((line_at(&text, 0), line_at(&text, 4)), (0, 1));
        assert_eq!(line_range(&text, 0), Some((0, 3)));
        assert_eq!(line_range(&text, 1), Some((3, 2)));
        assert_eq!(line_range(&text, 2), None);
        let mut edit = node(1);
        edit.states.editable = true;
        edit.text = "ab\ncd".into();
        edit.actions = vec![NodeAction::SetSelection];
        assert_eq!(set_selection(1, &edit, (3, 99)).unwrap().selection, (3, 5));
    }

    #[test]
    fn fr45_a_live_region_is_said_when_its_text_changes() {
        let status = |text: &str| Node {
            text: text.into(),
            live_region: LiveRegion::Assertive,
            ..node(1)
        };
        let mut shown = tree(vec![status("Saving")]);
        let changes = shown
            .apply(TreeUpdate {
                epoch: 1,
                roots: vec![1],
                nodes: vec![status("Saved")],
                ..TreeUpdate::default()
            })
            .unwrap();
        let said = live_texts(&shown, &changes);
        assert_eq!(said.len(), 1);
        assert_eq!(said[0].text, "Saved");
        assert_eq!(priority(&said[0]), 90);
    }

    #[test]
    fn fr45_a_change_is_announced_on_what_changed() {
        let mut before = tree(vec![
            Node {
                children: vec![2],
                ..node(1)
            },
            Node {
                text: "off".into(),
                ..node(2)
            },
        ]);
        let names = crate::tree_watch::names_of(&before);
        let changes = before
            .apply(TreeUpdate {
                epoch: 1,
                roots: vec![1],
                nodes: vec![Node {
                    text: "on".into(),
                    states: NodeStates {
                        checkable: true,
                        checked: true,
                        ..NodeStates::default()
                    },
                    ..node(2)
                }],
                ..TreeUpdate::default()
            })
            .unwrap();
        let batch = (changes, names);
        let said = notices(&before, &batch, true, 64);
        assert!(said.contains(&(AxTarget::Node(2), "AXValueChanged")));
        assert!(said.contains(&(AxTarget::Node(2), "AXTitleChanged")));
        // More than a client should hear one by one.
        assert_eq!(
            notices(&before, &batch, true, 1),
            vec![(AxTarget::Window, "AXLayoutChanged")]
        );
    }
}
