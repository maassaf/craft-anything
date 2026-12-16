use super::*;
use craft_anything_engine::inbox::InboxDir;
use craft_anything_engine::workspace::{TargetRef, Workspace};

#[test]
fn mcp_startup_rechecks_the_captured_owner_before_opening_an_investigation() -> Result<(), ToolError> {
    let dir = tempfile::tempdir().map_err(|e| ToolError::io("startup fixture", e))?;
    let ws = Workspace::create(dir.path(), "Original", "Build it", TargetRef::None)?;
    let inbox = InboxDir::for_project(&ws);
    let expected = ws.identity()?.generation().ok_or_else(|| ToolError::internal("fixture generation missing"))?;
    inbox.inbox.expect_generation(expected)?;
    ws.clone().delete()?;
    let replacement = Workspace::create_at(&ws.root, "Replacement", "Keep it", TargetRef::None, None)?;
    let opened = with_mcp_inbox(Some(&inbox), || open_or_create_project(&replacement.investigation_dir()));
    assert!(
        matches!(opened, Err(error) if error.code == craft_anything_evidence::ErrorCode::FileChanged),
        "MCP startup must reject the captured owner's replacement"
    );
    assert!(!replacement.investigation_dir().join("project.toml").exists());

    let fresh = InboxDir::for_project(&replacement);
    with_mcp_inbox(Some(&fresh), || open_or_create_project(&replacement.investigation_dir()))?;
    assert!(replacement.investigation_dir().join("project.toml").is_file());
    let standalone = InboxDir::new(dir.path().join("standalone-inbox"));
    let independent = dir.path().join("standalone.cany");
    with_mcp_inbox(Some(&standalone), || open_or_create_project(&independent))?;
    assert!(independent.join("project.toml").is_file());
    Ok(())
}
