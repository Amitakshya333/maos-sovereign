// Sample content only. Names and copy mirror the GUI's mock data; nothing here is read from the daemon.
export const THREADS = {
  ring: { tabs: ['Team'], items: [
    { k: 'date', s: 'Today 09:02' }, { k: 'me', s: 'Get the monthly close ready. Split it however you like.' },
    { k: 'bot', who: 'ring', at: '09:02', s: 'On it. Three of us can do this in parallel:\n- **Librarian** pulls the signed July baseline\n- **Analyst** compares it with the Q3 notes\n- **Writer** drafts the summary once the numbers hold' },
    { k: 'bot', who: 'librarian', note: 'joined to find the baseline', at: '09:03', s: 'Found it. `Monthly_Baseline.md`, signed 31 July. Two older copies are superseded, so I left them out.', files: ['Monthly_Baseline.md'] },
    { k: 'bot', who: 'analyst', note: 'joined to compare the numbers', at: '09:06', s: 'Total sits **4.2% under baseline**. One travel item needs a person to look at it.', steps: '6 steps · 1 file saved · 48s' },
    { k: 'bot', who: 'ring', at: '09:07', s: 'Numbers hold. Writer has the draft; it will be in your Inbox when it is ready.' } ] },
  analyst: { tabs: ['Q3 vs baseline', 'Vendor sweep'], items: [
    { k: 'date', s: 'Today 11:47' }, { k: 'me', s: 'Compare the Q3 budget notes against last month’s baseline' },
    { k: 'bot', who: 'analyst', at: '11:47', s: 'Here is what changed against the baseline:\n- **Shared operations** is 4.2% under, 1,840 saved across recurring vendors\n- **Equipment and tooling** is on target, within 0.6%\n- **Travel and training** has 1 item to look at before Friday', files: ['Q3_Budget_Notes.csv', 'Monthly_Baseline.md'], steps: '3 steps · 1 thing learned · 3s' } ] },
  writer: { tabs: ['Friday note'], items: [{ k: 'date', s: '2 December' }, { k: 'me', s: 'Draft the Friday status note' }, { k: 'bot', who: 'writer', at: '16:02', s: 'Drafted. It covers three milestones and one risk, in 140 words. I kept your usual sign-off.', files: ['Friday_Status.docx'], steps: '4 steps · 1 file saved · 21s' }] },
  librarian: { tabs: ['New thread'], items: [] }, monitor: { tabs: ['New thread'], items: [] }, dive: { tabs: ['New thread'], items: [] },
};
export const LAST = { ring: ['09:07', 'Writer has the draft'], analyst: ['now', 'Here is what changed against'], writer: ['2 Dec', 'Drafted. Three milestones'], librarian: ['', 'Finds and cites documents'], monitor: ['08:30', 'Folder check: no conflicts'], dive: ['', 'Uses this computer for you'] };
export const STARTERS = { librarian: ['Find the signed July baseline', 'Which SOP covers vendor onboarding?', 'What do we know about Project Atlas?'], monitor: ['Watch Downloads for new invoices', 'What changed overnight?', 'Read the scan I just added'], dive: ['Open last week’s workbook in Excel', 'Fill in this form from my notes', 'Tidy the windows on this screen'] };

export const PLAN = [['Read inspection_log.xlsx', 2.2], ['Find the SOP limits', 5.4, 'librarian'], ['Check 214 readings against the limits', 7.4], ['Draft the memo', 9.0], ['Save it to the Library', 99, 'you']];
export const RUN_JOIN = 'SOP-P12 rev 4 is the current one. Normal up to 4.5 mm/s, alarm at 7.1.';
export const RUN_ANSWER = 'I checked 214 readings against SOP-P12 rev 4.\n- **211 are normal**, all under 4.5 mm/s\n- **3 are above the alarm line**, all on pump P-12, all on night shift\n\nThe memo recommends a bearing check before Friday. It is ready to save.';

export const INBOX = {
  Queue: [
    { h: 'Needs you', items: [
      { id: 'mail', who: 'writer', t: 'Send the weekly summary to Priya Nair', s: 'Email · leaves this device', r: '8m', tone: 'warn', strict: 1, d: '# Weekly budget and milestone summary\n\n= To|priya.nair@workspace.local\n= Attached|Q3_Budget_Summary.xlsx\n= Draft|sha256 9f2c41be\n\n> Hello Priya,\n> Total spend is 4.2% under baseline across three categories. The workbook is attached for review.\n> Best, Maya\n\n~This is the only thing in your queue that leaves the machine, so it needs a typed~ **/send**~. If the draft changes, you will be asked again.~' },
      { id: 'move', who: 'ring', t: 'Move 14 files into 3 project folders', s: 'Files · can be undone', r: '15m', d: '# Move 14 files out of Downloads\n~Nothing is deleted. You can undo the whole batch afterwards.~\n\n= Projects/Atlas|6 files\n= Projects/Close|5 files\n= Projects/Vendors|3 files\n= Conflicts|none\n\n- `invoice_1044.pdf` goes to Vendors\n- `invoice_1045.pdf` goes to Vendors\n- `atlas_site_plan.pdf` goes to Atlas\n- and 11 more' },
      { id: 'q', who: 'analyst', t: 'Which baseline should I use for Q3?', s: 'Question · 2 options', r: '22m', d: '# Which baseline should I use for Q3?\nI found two signed baselines and they differ by 1.1%.\n\n- **July, signed 31 July** ~used in your last three reports~\n- **September, signed 2 October** ~newer, not used yet~\n\nReply below, or approve to go with July.' }] },
    { h: 'Working', items: [{ id: 'w', who: 'monitor', t: 'Morning folder check', s: 'Reading 3 of 9 new files', r: '12s', live: 1, d: '# Morning folder check\n% 0.33|Reading new files|3 of 9\n\n- `vendor_statement_08.pdf` ~read~\n- `scan_INV-1046.png` ~read~\n- `site_log.csv` ~reading now~' }] },
    { h: 'Done', items: [{ id: 'd', who: 'analyst', t: 'Budget variance summary', s: '4.2% under baseline', r: '06:10', ok: 1, d: '# Budget variance summary\nTotal is **4.2% under baseline** across three categories.\n\n= Saved as|Q3_Budget_Summary.xlsx\n= Took|48s, 6 steps\n= Checked|every total recomputed' }] }],
  Mail: [
    { h: 'Inbox', items: [
      { id: 'm1', t: 'Priya Nair', s: 'Re: vendor statements', r: '10:12', un: 1, d: '# Re: vendor statements\n\n= From|priya.nair@workspace.local\n= Received|today 10:12\n\nBoth August statements are attached. The second one replaces the copy from Monday.\n\nCan you confirm the total before I sign?' },
      { id: 'm2', t: 'Site office', s: 'Night shift log, week 39', r: '07:40', d: '# Night shift log, week 39\n\n= From|site@workspace.local\n\nThree readings on P-12 were high. Log attached.' }] },
    { h: 'Sent', items: [{ id: 'm3', t: 'Priya Nair', s: 'Weekly summary, week 38', r: 'Fri', d: '# Weekly summary, week 38\n\n= To|priya.nair@workspace.local\n= Approved|by you, typed /send' }] }],
  Contacts: [{ h: 'People', items: [
    { id: 'c1', t: 'Priya Nair', s: 'Finance', d: '# Priya Nair\n\n= Email|priya.nair@workspace.local\n= Role|Finance\n\nWriter can draft to this contact. Sending always asks you first.' },
    { id: 'c2', t: 'Site office', s: 'Shared mailbox', d: '# Site office\n\n= Email|site@workspace.local' }] }],
};
export const LIBRARY = {
  Vault: [
    { h: 'Operations', items: [
      { id: 'v1', t: 'Operations digest, today', s: 'daily', d: '~operations · written 23:30 by the nightly digest · sha256 2e7b5bb0~\n\n# Operations digest\nAll recurring schedules stayed on pace except [[project-atlas]] travel spend.\n\n## Highlights\n- Total Q3 spending sits **4.2% under baseline** across 3 cost centres, see [[quarterly-budget]]\n- Overnight ingest indexed 2 vendor statements cleanly\n- Contractor review is scheduled with [[vendor-onboarding]]' },
      { id: 'v2', t: 'Project Atlas', s: 'entity', d: '# Project Atlas\nTravel is the only category over plan. See [[quarterly-budget]].' },
      { id: 'v3', t: 'Vendor onboarding', s: 'topic', d: '# Vendor onboarding\n- Statement on file\n- Contact added\n- Review booked' }] },
    { h: 'Finance', items: [{ id: 'v4', t: 'Q3 quarterly budget', s: 'topic', d: '# Q3 quarterly budget\n\n= Baseline|July, signed\n= Variance|4.2% under\n\nTravel and training flagged 1 item on [[operations-digest]].' }] }],
  Files: [{ h: 'Recent', items: [
    { id: 'f1', t: 'Q3_Budget_Summary.xlsx', s: 'Analyst · 48 KB', r: '06:10', d: '# Q3_Budget_Summary.xlsx\n\n= Made by|Analyst\n= From|Q3_Budget_Notes.csv, Monthly_Baseline.md\n= Checked|every total recomputed\n\n## Preview\n= Shared operations|41,960   −4.2%\n= Equipment|18,210   −0.6%\n= Travel|6,480   +3.1%' },
    { id: 'f2', t: 'Friday_Status.docx', s: 'Writer · 31 KB', r: '2 Dec', d: '# Friday_Status.docx\n\n= Made by|Writer\n= Length|140 words' }] }],
  Evidence: [{ h: 'Needs a look', items: [
    { id: 'e1', t: 'scan_INV-1045.png', s: 'Text read at 71%', tone: 'warn', d: '# scan_INV-1045.png\nMonitor could not read the total with confidence.\n\n% 0.71|Text confidence|71%\n\n= Vendor|Harbor Supply\n= Date|14 September\n= Total|1,2?0.00\n\nApprove to accept what was read, or reply with the right total.' }] },
    { h: 'Verified', items: [{ id: 'e2', t: 'scan_INV-1044.png', s: 'Text read at 98%', ok: 1, d: '# scan_INV-1044.png\n% 0.98|Text confidence|98%' }] }],
  Memory: [{ h: 'Always used', items: [
    { id: 'k1', who: 'analyst', t: 'Show a delta % column in comparisons', s: 'learned from you', d: '# Show a delta % column in comparisons\n> “Always show a delta % column next to budget variance.”\n\n= Known by|Analyst\n= Used|always\n\n% 0.08|Analyst memory|199 of 2,400' },
    { id: 'k2', who: 'analyst', t: 'Compare Q3 with the signed July baseline', s: 'learned from you', d: '# Compare Q3 with the signed July baseline\n> “Use the July baseline for Q3 variance.”' }] },
    { h: 'When relevant', items: [{ id: 'k3', who: 'writer', t: 'Flag invoices older than 14 days', s: 'learned in chat', d: '# Flag invoices older than 14 days\nUsed when drafting monthly notes.' }] }],
};
export const SYSTEM = {
  Models: [{ h: 'On the GPU', items: [
    { id: 'g1', t: 'Qwen 14B', s: 'reasoning · resident', ok: 1, d: '# Qwen 14B\n~Answers coworker chat and plans.~\n\n% 0.71|Video memory|5.7 of 8.0 GB\n% 0.34|Context|5.6k of 16k\n\n= Role|reasoning\n= Speed|31 tokens a second' }] },
    { h: 'On disk', items: [
      { id: 'g2', t: 'Qwen Coder 7B', s: 'code · 4.7 GB', d: '# Qwen Coder 7B\nLoads when you open Code. Swapping takes about 6 seconds.' },
      { id: 'g3', t: 'Qwen VL 7B', s: 'vision · 5.4 GB', d: '# Qwen VL 7B\nLoads for scans and for Dive.' }] }],
  Activity: [{ h: 'Today', items: [
    { id: 'a1', t: 'Approval allowed', s: '#1846 · approvals', r: '11:52', ok: 1, d: '# Approval allowed\n\n= Sequence|#1846\n= Kind|approvals\n= Hash|7c1e09aa41f0\n= Previous|5e1151a45155\n\nThe chain is intact from #1 to here.' },
    { id: 'a2', t: 'File saved', s: '#1845 · tools', r: '11:47', d: '# File saved\n\n= Sequence|#1845\n= Hash|5e1151a45155' },
    { id: 'a3', t: 'Routine finished', s: '#1844 · routines', r: '08:30', d: '# Routine finished\n\n= Sequence|#1844\n= Hash|b20c77d1e934' }] }],
  Settings: [
    { h: 'This computer', items: [
      { id: 's1', t: 'Appearance', s: 'Dark', d: '# Appearance\n\n= Theme|Dark   ~ctrl t switches~\n= Motion|Full\n= Faces|On\n= Density|Comfortable' },
      { id: 's2', t: 'Keyboard and mouse', s: 'F3 selects text', d: '# Keyboard and mouse\n\n= Clicks and wheel|On\n= Select text|F3 hands the mouse back to your terminal' }] },
    { h: 'Organisation', items: [
      { id: 's3', t: 'Daily brief', s: '08:00', d: '# Daily brief\n\n= Time|08:00\nPut together from counts and files. It makes no model calls.' },
      { id: 's4', t: 'Sources', s: '3 folders', d: '# Sources\n- Downloads\n- Vendor statements\n- Scans' },
      { id: 's5', t: 'Members and clearances', s: '4 people', d: '# Members and clearances\n\n= Admins|1\n= Members|3' }] }],
};
export const WEEK = [[0, 8.5, 'monitor', 'Folder check'], [1, 8.5, 'monitor', 'Folder check'], [2, 8.5, 'monitor', 'Folder check'], [3, 8.5, 'monitor', 'Folder check'], [4, 8.5, 'monitor', 'Folder check'], [2, 10, 'analyst', 'Budget variance'], [4, 16, 'writer', 'Weekly summary'], [0, 13, 'librarian', 'Index new SOPs'], [3, 14, 'analyst', 'Vendor sweep']];
export const ROUTINES = [
  { who: 'monitor', t: 'Check the folders each morning', s: 'Weekdays 08:30', st: 'done', r: 'ran 08:30' },
  { who: 'writer', t: 'Draft the weekly summary', s: 'Fridays 16:00', st: 'needs you', r: 'ran 2h ago' },
  { who: 'analyst', t: 'Compare the budget variance', s: 'Wednesdays 10:00', st: 'next', r: 'ran yesterday' },
  { who: 'analyst', t: 'Sweep vendor statements', s: 'Thursdays 14:00', st: 'next', r: 'in 3 days' },
  { who: 'librarian', t: 'Index new procedures', s: 'Mondays 13:00', st: 'paused', r: 'paused by you' }];

export const TREE = [['▾', 'crates', 0], ['▾', 'sovereign-llm', 1], [' ', 'budget.rs', 2, 'M'], [' ', 'client.rs', 2], [' ', 'gpu.rs', 2], ['▾', 'tests', 1], [' ', 'budget_tests.rs', 2, 'A'], ['▸', 'sovereign-kb', 1], ['▸', 'sovereign-safety', 1], ['▸', 'docs', 0], [' ', 'Cargo.toml', 0], [' ', 'sovereign.toml', 0]];
export const CODE = [
  [38, ' ', '/// Keep the newest turns that fit in the model window.'],
  [39, ' ', 'pub fn fit_to_budget(turns: &[Turn], budget: usize) -> Vec<Turn> {'],
  [40, ' ', '    let mut used = 0;'],
  [41, '-', '    let mut kept = Vec::new();'],
  [41, '+', '    let mut kept = Vec::with_capacity(turns.len());'],
  [42, ' ', '    for turn in turns.iter().rev() {'],
  [43, '-', '        used += turn.text.len() / 4;'],
  [43, '+', '        let cost = turn.tokens.unwrap_or_else(|| estimate(&turn.text));'],
  [44, '+', '        if used + cost > budget {'],
  [45, '+', '            break; // never split a turn'],
  [46, '+', '        }'],
  [47, '+', '        used += cost;'],
  [48, ' ', '        kept.push(turn.clone());'],
  [49, ' ', '    }'], [50, ' ', '    kept.reverse();'], [51, ' ', '    kept'], [52, ' ', '}'], [53, ' ', ''],
  [54, ' ', 'fn estimate(text: &str) -> usize {'], [55, ' ', '    text.chars().count().div_ceil(4).max(1)'], [56, ' ', '}']];
export const TERM = [['$ ', 'cargo test -p sovereign-llm budget'], ['', '   Compiling sovereign-llm v0.4.0'], ['', '    Finished test profile in 4.18s'], ['ok', 'budget::keeps_newest_turns'], ['ok', 'budget::never_splits_a_turn'], ['ok', 'budget::counts_multibyte_text'], ['sum', '3 passed, 0 failed in 0.02s']];
export const GRAPH = { nodes: [['operations-digest', 0.5, 0.45, 'analyst'], ['quarterly-budget', 0.76, 0.24, 'writer'], ['project-atlas', 0.24, 0.25, 'librarian'], ['vendor-onboarding', 0.3, 0.76, 'librarian'], ['harbor-supply', 0.12, 0.55, 'monitor'], ['july-baseline', 0.87, 0.56, 'writer'], ['travel-policy', 0.6, 0.82, 'ring'], ['sop-p12', 0.52, 0.1, 'monitor']], edges: [[0, 1], [0, 2], [0, 3], [1, 2], [1, 5], [3, 4], [0, 6], [2, 4], [1, 7], [2, 7], [5, 6]] };
export const RUNS = [['analyst', 'Checked the inspection log', '5 steps', '14s', 'ok'], ['monitor', 'Morning folder check', '3 of 9 files', 'now', 'live'], ['writer', 'Weekly summary', 'waiting for /send', '8m', 'warn'], ['analyst', 'Budget variance summary', '6 steps', '48s', 'ok'], ['dive', 'Changed one cell in Excel', '4 steps', '22s', 'ok'], ['librarian', 'Indexed 2 vendor statements', '2 steps', '9s', 'ok']];
export const AWAY = [['librarian', 'Indexed 2 vendor statements', '06:20', 'library', 'Vault'], ['analyst', 'Budget variance, 4.2% under', '06:10', 'inbox', 'Queue'], ['monitor', 'Backed up the audit log', '02:00', 'system', 'Activity'], ['ring', 'Wrote the nightly digest', '23:30', 'library', 'Vault']];
export const TODAY = [[8.5, 'monitor', 'Folder check'], [10, 'analyst', 'Budget variance'], [14, 'analyst', 'Vendor sweep'], [16, 'writer', 'Weekly summary']];
export const FILES = ['inspection_log.xlsx', 'Q3_Budget_Notes.csv', 'Monthly_Baseline.md', 'SOP-P12.pdf', 'Vibration_Memo.docx'];
export const MODELS = [['Auto', 'picks for you'], ['Qwen 14B', '9.0 GB  loaded'], ['Qwen Coder 7B', '4.7 GB  fits'], ['Granite 8B', '5.1 GB  fits']];
export const QUIPS = {
  ring: ['Who should we put on it?', 'I have the whole team here.', 'Say the word.'], analyst: ['Give me something to compare.', 'I checked it twice.', 'The numbers hold. So far.'], writer: ['First draft or final?', 'I can make that shorter.', 'Who is it for?'],
  librarian: ['I know where that is.', 'With the source, always.', 'Quietly, please.'], monitor: ['Nothing moved. I looked.', 'Still watching.', 'All quiet here.'], dive: ['Which window?', 'I ask before I click.', 'Hands ready.'] };
