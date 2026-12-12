// Contract checks for WAVE 3 UI (D-01, X-02..X-05, D1, A-01..A-03, S2-06/10).
// Source-text contract style (same as verify-w2-code-ui.mjs).
import fs from 'node:fs';

function read(rel) {
  try { return fs.readFileSync(rel, 'utf8'); } catch { return ''; }
}

const routines = read('web-gui/src/ring/RoutinesView.tsx');
const memory = read('web-gui/src/ring/MemoryView.tsx');
const library = read('web-gui/src/ring/LibraryView.tsx');
const vault = read('web-gui/src/ring/CompanyVaultView.tsx');
const inbox = read('web-gui/src/ring/InboxView.tsx');
const ringClient = read('web-gui/src/ring/ringClient.ts');
const chat = read('web-gui/src/views/ChatView.tsx');
const approvals = read('web-gui/src/views/ApprovalsView.tsx');
const audit = read('web-gui/src/views/AuditView.tsx');

let failures = 0;
function check(label, ok) {
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${label}`);
  if (!ok) failures++;
}

// --- D-01 safe destructive deletes (two-click confirm) ---
check('D-01 Routines inline Delete? confirm', routines.includes('Delete?') && routines.includes('confirmDeleteId'));
check('D-01 Routines Confirm/Cancel actions', routines.includes('>Confirm<') || routines.includes('Confirm') && routines.includes('data-testid={`routine-del-confirm-'));
check('D-01 Memory inline Delete? confirm', memory.includes('Delete?') && memory.includes('confirmDeleteId'));

// --- X-04 / S2-06 routines ---
check('X-04 no hardcoded file_organize recipe', !routines.includes("recipe_id: 'file_organize'"));
check('X-04 selectable task mode (freeform/file_organize/digest)', routines.includes('freeform') && routines.includes('digest'));
check('X-04 run-history errors surfaced (not empty masquerade)', routines.includes('runsError'));
check('X-04 run-history Retry action', routines.includes('Retry') && routines.includes('runs'));
check('X-04 search input', routines.includes('data-testid="routine-search-input"'));
check('X-04 coworker filter', routines.includes('data-testid="routine-coworker-filter"'));
check('X-04 week card quick Run action', routines.includes('routine-week-run-'));
check('X-04 week card quick Toggle action', routines.includes('routine-week-toggle-'));

// --- X-02 / S2-03 / S2-04 library ---
check('X-02 ringClient listLibraryFiles helper', ringClient.includes('listLibraryFiles') && ringClient.includes('/api/ring/files'));
check('X-02 no threads.slice(0, 8)', !library.includes('threads.slice(0, 8)'));
check('X-02 unfiled handles backslashes', library.includes('[\\\\/]') || library.includes('[\\/]'));
check('X-02 no faked timestamps', !library.includes('new Date().toISOString()'));
check('X-02 sort control', library.includes('data-testid="library-sort"'));
check('X-02 preview failure + Retry', library.includes('previewError') && library.includes('data-testid="library-preview-retry"'));

// --- X-03 / S2-05 vault ---
check('X-03 no .catch(() => []) swallows', !vault.includes('.catch(() => [])'));
check('X-03 Searching… state', vault.includes('Searching…'));
check('X-03 No notes matching… state', vault.includes('No notes matching'));
check('X-03 hit count shown', /result/.test(vault) && vault.includes('searchHits.length'));
check('X-03 graph zoom in button', vault.includes('data-testid="vault-graph-zoom-in"'));
check('X-03 graph zoom out/reset buttons', vault.includes('data-testid="vault-graph-zoom-out"') && vault.includes('data-testid="vault-graph-reset"'));
check('X-03 local-file provenance badge', vault.includes('data-testid="vault-provenance"'));
check('X-03 debounced search (300ms)', vault.includes('300'));

// --- X-05 / S2-02 inbox ---
check('X-05 ringClient saveInboxBrief PUT', ringClient.includes('saveInboxBrief') && ringClient.includes("'PUT'"));
check('X-05 brief localStorage fallback on 404', ringClient.includes('maos:inbox:brief'));
check('X-05 no hardcoded analyst in Ask about this', !inbox.includes("onGoCoworkers('analyst')"));
check('X-05 no raw ap.tool.replace label', !inbox.includes('ap.tool.replace'));
check('X-05 inline Approve/Deny via decideApproval', inbox.includes('decideApproval'));
check('X-05 per-tab empty copy (working)', inbox.includes('Nothing is running'));
check('X-05 per-tab empty copy (waiting)', inbox.includes('Nothing is waiting'));
check('X-05 per-tab empty copy (done)', inbox.includes('Nothing completed yet'));
check('X-05 inbox search input', inbox.includes('data-testid="inbox-search-input"'));
check('X-05 no silent catch(() => null) in loadAll', !inbox.includes('getRingConfig().catch(() => null)'));

// --- D1 team chat redefinition ---
check('D1 ephemeral clarity note', chat.includes('Ephemeral — history stays in this tab'));
check('D1 Send to Coworkers handoff button', chat.includes('data-testid="chat-send-coworkers-btn"') && chat.includes('Send to Coworkers'));
check('D1 handoff writes maos:cw:draft-prompt', chat.includes("localStorage.setItem(\n                  'maos:cw:draft-prompt'") || chat.includes("'maos:cw:draft-prompt'"));
check('D1 handoff switches to coworkers route', chat.includes('#/ring'));
check('D1/X-01 no raw JSON tool arguments dump', !chat.includes('JSON.stringify(tc.arguments') && !chat.includes('JSON.stringify(apr.args'));
check('D1/X-01 plain tool labels', chat.includes('plainToolLabel'));

// --- A-01/A-02 approvals ---
check('A-01 no raw JSON args in ApprovalsView', !approvals.includes('JSON.stringify(apr.args'));
check('A-01 structured labeled rows helper', approvals.includes('approvalArgRows') || approvals.includes('buildApprovalPreview'));
check('A-01 high-risk Allow confirmation step', approvals.includes('confirmingAllowId') || approvals.includes('Confirm allow'));
check('A-02 history includes ring_approval_* events', approvals.includes('ring_approval_'));
check('A-02 history includes code_tool events', approvals.includes('code_tool'));

// --- A-03/S2-10 audit ---
check('S2-10 classify ring_* as Coworkers', audit.includes("'Coworkers'") && audit.includes("startsWith('ring_')"));
check('S2-10 classify vault_*/discovery_* as Vault', audit.includes("'Vault'") && audit.includes("startsWith('vault_')") && audit.includes("startsWith('discovery_')"));
check('S2-10 classify code_* as Code', audit.includes("'Code'") && audit.includes("startsWith('code_')"));
check('S2-10 classify memory_*/routine_*', audit.includes("startsWith('memory_')") && audit.includes("startsWith('routine_')"));
check('X-01 plain audit summary formatter', audit.includes('summarizeAuditEvent'));
check('X-01 payload cell not raw JSON dump', !audit.includes('{JSON.stringify(ev.event)}'));
check('A-03 Reset filters button in empty state', audit.includes('data-testid="audit-reset-filters"') && audit.includes('Reset filters'));

console.log(failures === 0 ? '\nW3 UI CHECK PASS' : `\nW3 UI CHECK FAIL (${failures})`);
process.exit(failures === 0 ? 0 : 1);
