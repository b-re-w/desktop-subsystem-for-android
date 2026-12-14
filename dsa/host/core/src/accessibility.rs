//! The accessibility tree of a task's window (the shared core's), with Android's own rules on
//! top: what role each Android widget class has ([`role_of`], [`GuestRole`]).

pub use dsx_window::accessibility::*;

/// What a node is, by Android's classes: [`Node::role_by`] with [`role_of`].
pub trait GuestRole {
    /// What the node is.
    fn role(&self) -> Role;
}

impl GuestRole for Node {
    fn role(&self) -> Role {
        self.role_by(role_of)
    }
}

/// The part of a class name after its last dot (`Button` for `android.widget.Button`).
fn simple_name(class_name: &str) -> &str {
    class_name.rsplit(['.', '$']).next().unwrap_or(class_name)
}

/// Works out a node's role from its Android class and states. The class is matched by its
/// simple name, so the platform's widgets and their AndroidX and Material counterparts
/// (`androidx.appcompat.widget.AppCompatCheckBox`, `com.google.android.material.button.
/// MaterialButton`) map alike.
pub fn role_of(class_name: &str, states: &NodeStates, has_range: bool) -> Role {
    let name = simple_name(class_name);
    let has = |part: &str| name.contains(part);
    if states.heading {
        return Role::Heading;
    }
    if has("Switch") || has("ToggleButton") {
        return Role::Switch;
    }
    if has("CheckBox") || has("CheckedTextView") {
        return Role::CheckBox;
    }
    if has("RadioButton") {
        return Role::RadioButton;
    }
    if has("EditText") || has("SearchView") || has("AutoCompleteTextView") || states.editable {
        return Role::Edit;
    }
    if has("SeekBar") || has("Slider") || has("RatingBar") {
        return Role::Slider;
    }
    if has("ProgressBar") || has("ProgressIndicator") {
        return if has_range && states.focusable {
            Role::Slider
        } else {
            Role::ProgressBar
        };
    }
    if has("Spinner") {
        return Role::ComboBox;
    }
    if has("Button") || has("FloatingActionButton") || has("Chip") {
        return Role::Button;
    }
    if has("WebView") {
        return Role::WebView;
    }
    if has("TabWidget") || has("TabLayout") {
        return Role::TabList;
    }
    if has("TabView") || name == "Tab" {
        return Role::Tab;
    }
    if has("GridView") {
        return Role::Grid;
    }
    if has("ListView") || has("RecyclerView") {
        return Role::List;
    }
    if has("ScrollView") || has("ViewPager") || has("NestedScrollView") {
        return Role::ScrollView;
    }
    if has("Toolbar") || has("ActionBar") {
        return Role::Toolbar;
    }
    if has("MenuView") || has("PopupMenu") {
        return Role::Menu;
    }
    if has("MenuItem") {
        return Role::MenuItem;
    }
    if has("ImageView") {
        return if states.clickable {
            Role::Button
        } else {
            Role::Image
        };
    }
    if has("TextView") || has("Text") {
        return if states.clickable || states.long_clickable {
            Role::Button
        } else {
            Role::Text
        };
    }
    if states.scrollable {
        return Role::ScrollView;
    }
    if has("Layout") || name == "View" || name == "ViewGroup" {
        // A clickable layout is a list row or a card the user taps as one.
        return if states.clickable {
            Role::ListItem
        } else {
            Role::Group
        };
    }
    if states.clickable {
        Role::Button
    } else {
        Role::Unknown
    }
}
