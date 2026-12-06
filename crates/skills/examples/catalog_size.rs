//! Spec 0003 S3: what the approach guides cost a run that gets no delivery.
//! Prints the "Approach guides" section and the approach tool definitions
//! in tokens (4 characters each, the estimate the cap uses), for the
//! bundled guides and for a library of 50 (the bundled "use when" lines
//! repeated under new ids).
//!
//! `cargo run -p rusty-skills --example catalog_size`

use rusty_skills::tools::approach_tools;
use rusty_skills::{
    approach_catalog_prompt, bundled, estimate_tokens, Skill, SkillCatalog, CATALOG_TOKEN_CAP,
};

fn measure(name: &str, guides: Vec<Skill>) {
    let count = guides.len();
    let catalog = SkillCatalog::from_skills(guides);
    let section = approach_catalog_prompt(&catalog);
    let listed = section
        .lines()
        .filter(|line| line.starts_with("- `"))
        .count();
    let tools: usize = approach_tools(catalog, true)
        .iter()
        .map(|tool| {
            let descriptor = tool.descriptor();
            let schema = descriptor.input_schema.to_string();
            estimate_tokens(&format!(
                "{} {} {schema}",
                descriptor.id.as_str(),
                descriptor.description
            ))
        })
        .sum();
    let section_tokens = estimate_tokens(&section);
    println!(
        "{name}: {count} guides, {listed} listed; section {section_tokens} tokens (cap {CATALOG_TOKEN_CAP}); \
         approach tools {tools} tokens; total over guides off {} tokens",
        section_tokens + tools
    );
}

fn main() {
    let starters: Vec<Skill> = bundled::skills()
        .into_iter()
        .map(|guide| guide.expect("bundled guide parses"))
        .collect();
    measure("bundled", starters.clone());
    let library = (0..50)
        .map(|i| {
            let mut guide = starters[i % starters.len()].clone();
            guide.name = format!("{}-{i:02}", guide.name);
            guide
        })
        .collect();
    measure("library of 50", library);
}
