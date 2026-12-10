//! Library usage: `cargo run --example library`
use remotelint::{Config, lint_source};

fn main() {
    let src = r#"
local Remotes = game:GetService("ReplicatedStorage").Remotes
Remotes.Damage.OnServerEvent:Connect(function(player, target, amount)
    target.Humanoid:TakeDamage(amount)
end)
"#;
    let report = lint_source(src, "Combat.server.luau", &Config::default()).expect("parses");
    println!("{} handler(s) analysed", report.handlers);
    for f in report.findings {
        println!("{}:{} {} {}", f.line, f.column, f.rule_id, f.message);
    }
}
