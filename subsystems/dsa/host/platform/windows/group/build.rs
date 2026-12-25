//! Gives `dsa-app` its name, version and icon. Each app runs it under a name of its own, with the
//! app's name and icon in a file of resources beside it.

use dsa_exe_resources::{build_version, embed_with, mui, names, PROCESS_BY_APP, PROCESS_KEPT};

const ICON: &str = "../installer/setup-ui/assets/logo.ico";

fn main() {
    let version = build_version();
    let config = mui::program_config("dsa-app", &version, &PROCESS_BY_APP, &PROCESS_KEPT);
    embed_with("dsa-app", names::APP_GROUP, None, ICON, vec![config]);
}
