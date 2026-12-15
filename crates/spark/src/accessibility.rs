use accesskit::{Action, Node, NodeId, Rect, Role, Toggled, Tree, TreeId, TreeUpdate};
use spark_core::Ui;

const ROOT: NodeId = NodeId(0);

pub(crate) fn update(ui: &Ui, title: &str, scale: f32, initial: bool) -> TreeUpdate {
    let mut nodes = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut focus = ROOT;
    for widget in ui.visible_widgets() {
        let id = NodeId(widget.id);
        if id == ROOT || !seen.insert(id) {
            continue;
        }
        let role = match widget.kind {
            "button" => Role::Button,
            "checkbox" => Role::CheckBox,
            "slider" => Role::Slider,
            "text_field" => Role::TextInput,
            "text_area" => Role::MultilineTextInput,
            "scroll" => Role::ScrollView,
            _ => continue,
        };
        let mut node = Node::new(role);
        let r = widget.rect;
        node.set_bounds(Rect {
            x0: f64::from(r.x * scale),
            y0: f64::from(r.y * scale),
            x1: f64::from((r.x + r.w) * scale),
            y1: f64::from((r.y + r.h) * scale),
        });
        let label = widget.accessible_label.as_deref().unwrap_or(if role == Role::Button && !widget.text.is_empty() {
            &widget.text
        } else {
            &widget.name
        });
        node.set_label(label);
        if role != Role::ScrollView {
            node.add_action(Action::Focus);
        }
        if ui.focus == Some(widget.id) {
            focus = id;
        }
        if matches!(role, Role::Button | Role::CheckBox) {
            node.add_action(Action::Click);
        }
        if role == Role::CheckBox {
            node.set_toggled(if widget.text == "checked" { Toggled::True } else { Toggled::False });
        }
        if matches!(role, Role::TextInput | Role::MultilineTextInput) {
            node.set_value(widget.text.as_str());
            node.add_action(Action::SetValue);
        }
        if let Some((value, min, max)) = widget.range {
            node.set_numeric_value(f64::from(value));
            node.set_min_numeric_value(f64::from(min));
            node.set_max_numeric_value(f64::from(max));
            node.add_action(Action::SetValue);
        }
        nodes.push((id, node));
    }
    let mut root = Node::new(Role::Window);
    root.set_label(title);
    root.set_children(nodes.iter().map(|(id, _)| *id).collect::<Vec<_>>());
    nodes.push((ROOT, root));
    TreeUpdate { nodes, tree: initial.then(|| Tree::new(ROOT)), tree_id: TreeId::ROOT, focus }
}
