//! Agent skill and `colab-blender` CLI shortcut installer (filled in by the skills package).

/// The `colab-blender` skill shipped inside the binary and written to the agents' skill dirs.
pub const SKILL_MD: &str = include_str!("../../skills/colab-blender/SKILL.md");

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_skill_has_frontmatter_with_name_and_metadata_version() {
        let md = super::SKILL_MD;
        assert!(md.starts_with("---\n"), "SKILL.md must start with YAML frontmatter");
        let end = md[4..].find("\n---").expect("frontmatter must be closed") + 4;
        let front = &md[4..end];
        assert!(front.lines().any(|l| l.trim() == "name: colab-blender"), "{front}");
        assert!(front.lines().any(|l| l.trim_start().starts_with("description:")), "{front}");
        assert!(front.contains("metadata:") && front.contains("version:"), "{front}");
        assert!(
            !front.lines().any(|l| l.starts_with("version:")),
            "top-level `version` is not portable; use metadata.version"
        );
    }
}
