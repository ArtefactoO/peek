use super::*;

#[test]
fn recognizes_handler_and_translation_labels_but_ignores_conditional_icons() {
    let text = r#"
      const columns: ColumnDef<Row>[] = [
        { cell: () => <Button>{ok ? <YesIcon /> : <NoIcon />}</Button> },
        { cell: () => <Button>{ok && <YesIcon />}</Button> },
        { cell: () => <Button>{t('see.details')}</Button> },
      ];
      const view = <><SaveBar/><Button onClick={actions.onCancel} /><Drawer footer={
        <Button>{t('actions.delete')}</Button>
      } /></>;
    "#;
    let source = Source::parse("ui.tsx", text).unwrap();
    let rules = Rules {
        forbid_savebar_with_manual_actions: true,
        forbid_button_in_column_def: true,
        forbid_delete_in_drawer_footer: true,
        ..Rules::default()
    };
    let mut findings = Vec::new();
    inspect(
        &source,
        text,
        &rules,
        |_, _| {},
        |_, rule, _| findings.push(rule.to_owned()),
    );
    assert_eq!(
        findings,
        [
            "button-in-column-def",
            "savebar-manual-actions",
            "delete-in-drawer-footer"
        ]
    );
}
