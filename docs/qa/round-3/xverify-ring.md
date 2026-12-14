# Round 3 Cross-Verification — Ring & Notch Fixes (Seat p5)

- **Target:** Live daemon `http://127.0.0.1:7341/` (`main` @ `955f0fe`)
- **Tooling:** Real headless Microsoft Edge via CDP (temporary script in `%TEMP%`, zero source edits, zero commits)
- **Telemetry:** `0` console errors, `0` page errors, `0` HTTP `>= 400` responses

## PASS / FAIL Evidence Table

| ID | Route & Viewport | Check | Expected | Observed Evidence | Verdict |
|---|---|---|---|---|---|
| `R3-P7-01` | `#/notch` (`1440x900`) | Idle pill -> Hub -> focus `[data-testid='notch-handoff-input']` | Inner input has `outlineStyle == 'none'` / no double focus ring; `.island-cmd-row` renders single `:focus-within` ring | `isActiveElement: true`, `inputOutlineStyle: 'none'` (UA default `outlineWidth: '3px'` unpainted when `none`), `inputBoxShadow: 'none'`, `inputBorder: '0px none'`, `rowMatchesFocusWithin: true`, `rowOutline: 'solid 2px'` ([xverify-r3-p7-01-notch-focus.png](file:///C:/maos-sovereign/docs/qa/round-3/shots/p5/xverify-r3-p7-01-notch-focus.png)) | **PASS** |
| `R3-P7-02` | `#/settings` -> `Island` (`1440x900`) | Island copy + `Preview notch` `window.open` args | Zero `440×360` / `440x360` copy; adaptive `440×<hubHeight>` shown and passed to `window.open` | `legacy440x360Found: false`, copy displays `440×440`, `window.open` called with `('#/notch', '_blank', 'width=440,height=440')` matching `hubTargetHeight` ([xverify-r3-p7-02-settings-island.png](file:///C:/maos-sovereign/docs/qa/round-3/shots/p5/xverify-r3-p7-02-settings-island.png)) | **PASS** |
| `R3-P7-03` | `#/inbox` (`390x844`, Dark & Light) | Composer wrap, placeholder clarity, Daily brief header, horizontal overflow | Composer meta row above input (`What do you want done?` uncropped), Daily brief header clean horizontal layout, `docOverflowX == 0` | Dark & Light identical layout: `docOverflowX: 0`, `metaRect.bottom: 282 <= inpRect.top: 289`, `inpInnerWidth: 262px >= placeholderWidth: 158px` (`placeholderFitsUncropped: true`), `.cw-brief-title` `1` line (`width: 154px`), `.cw-brief-head-actions` clear below at `top: 404` ([dark](file:///C:/maos-sovereign/docs/qa/round-3/shots/p5/xverify-r3-p7-03-inbox-390-dark.png), [light](file:///C:/maos-sovereign/docs/qa/round-3/shots/p5/xverify-r3-p7-03-inbox-390-light.png)) | **PASS** |
