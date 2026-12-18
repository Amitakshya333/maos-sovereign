// Contacts manager: caller-scoped search/add/edit/delete over /api/ring/contacts.
// Reused standalone (#/contacts), as a Mail tab, and in Settings -> People -> Contacts.
import React, { useCallback, useEffect, useState } from 'react';
import { useSession } from '../api/sessionStore';
import { applyContactPatch, removeContactFromList, validateContactInput } from './mailModel';
import { addContact, deleteContact, listContacts, patchContact } from './ringClient';
import type { RingContact } from './ringTypes';
import './mail.css';

interface ContactDraft {
  name: string;
  email: string;
  role: string;
  aliases: string;
}

const EMPTY_DRAFT: ContactDraft = { name: '', email: '', role: '', aliases: '' };

function errText(err: unknown, fallback: string): string {
  return err instanceof Error ? err.message : fallback;
}

export const ContactsView: React.FC<{ embedded?: boolean }> = ({ embedded = false }) => {
  const { token } = useSession();
  const [contacts, setContacts] = useState<RingContact[]>([]);
  const [q, setQ] = useState('');
  const [debouncedQ, setDebouncedQ] = useState('');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [addDraft, setAddDraft] = useState<ContactDraft>(EMPTY_DRAFT);
  const [editingId, setEditingId] = useState<number | null>(null);
  const [editDraft, setEditDraft] = useState<ContactDraft>(EMPTY_DRAFT);
  const [confirmDeleteId, setConfirmDeleteId] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const t = window.setTimeout(() => setDebouncedQ(q), 300);
    return () => window.clearTimeout(t);
  }, [q]);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      setContacts(await listContacts(debouncedQ.trim() ? debouncedQ.trim() : undefined));
    } catch (err) {
      setError(errText(err, 'Could not load contacts.'));
    } finally {
      setLoading(false);
    }
  }, [debouncedQ, token]);

  useEffect(() => {
    void load();
  }, [load]);

  const handleAdd = async () => {
    const checked = validateContactInput(addDraft);
    if (!checked.ok) {
      setError(checked.error);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const res = await addContact(
        checked.value.name,
        checked.value.email,
        checked.value.role,
        checked.value.aliases || undefined,
      );
      setAddDraft(EMPTY_DRAFT);
      setNote('Contact added.');
      if (res.contact) {
        setContacts((prev) => [res.contact as RingContact, ...prev]);
      } else {
        await load();
      }
    } catch (err) {
      setError(errText(err, 'Could not add contact.'));
    } finally {
      setBusy(false);
    }
  };

  const startEdit = (c: RingContact) => {
    setEditingId(c.id);
    setEditDraft({ name: c.name, email: c.email, role: c.role ?? '', aliases: c.aliases ?? '' });
    setConfirmDeleteId(null);
  };

  const saveEdit = async (id: number) => {
    const checked = validateContactInput(editDraft);
    if (!checked.ok) {
      setError(checked.error);
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const updated = await patchContact(id, checked.value);
      setContacts((prev) => applyContactPatch(prev, updated));
      setEditingId(null);
      setNote('Contact updated.');
    } catch (err) {
      setError(errText(err, 'Could not update contact.'));
    } finally {
      setBusy(false);
    }
  };

  const handleDelete = async (id: number) => {
    setBusy(true);
    setError(null);
    try {
      await deleteContact(id);
      setContacts((prev) => removeContactFromList(prev, id));
      setConfirmDeleteId(null);
      if (editingId === id) setEditingId(null);
      setNote('Contact deleted.');
    } catch (err) {
      setError(errText(err, 'Could not delete contact.'));
    } finally {
      setBusy(false);
    }
  };

  const draftInputs = (
    draft: ContactDraft,
    setDraft: React.Dispatch<React.SetStateAction<ContactDraft>>,
    prefix: string,
  ) => (
    <>
      <input
        className="cw-mail-input"
        type="text"
        value={draft.name}
        onChange={(e) => setDraft((d) => ({ ...d, name: e.target.value }))}
        placeholder="Name"
        aria-label={`${prefix} contact name`}
      />
      <input
        className="cw-mail-input"
        type="email"
        value={draft.email}
        onChange={(e) => setDraft((d) => ({ ...d, email: e.target.value }))}
        placeholder="name@maos.local"
        aria-label={`${prefix} contact email`}
      />
      <input
        className="cw-mail-input"
        type="text"
        value={draft.role}
        onChange={(e) => setDraft((d) => ({ ...d, role: e.target.value }))}
        placeholder="Role (optional)"
        aria-label={`${prefix} contact role`}
      />
      <input
        className="cw-mail-input"
        type="text"
        value={draft.aliases}
        onChange={(e) => setDraft((d) => ({ ...d, aliases: e.target.value }))}
        placeholder="Aliases, comma separated"
        aria-label={`${prefix} contact aliases`}
      />
    </>
  );

  const body = (
    <>
      <div className="cw-mail-form-row">
        <input
          className="cw-mail-input cw-mail-search"
          type="search"
          value={q}
          onChange={(e) => setQ(e.target.value)}
          placeholder="Search contacts…"
          aria-label="Search contacts"
          data-testid="contacts-search"
        />
      </div>
      <div className="cw-mail-form-row" data-testid="contacts-add-form">
        {draftInputs(addDraft, setAddDraft, 'New')}
        <button type="button" className="cw-btn cw-btn-primary" disabled={busy} onClick={() => void handleAdd()}>
          Add contact
        </button>
      </div>
      {error && (
        <div className="cw-mail-error" role="alert">
          {error}
        </div>
      )}
      {note && (
        <div className="cw-mail-meta-line" role="status">
          {note}
        </div>
      )}
      {loading && contacts.length === 0 ? (
        <div className="cw-mail-empty">Loading contacts…</div>
      ) : contacts.length === 0 ? (
        <div className="cw-mail-empty">No contacts yet. Add one above.</div>
      ) : (
        contacts.map((c) =>
          editingId === c.id ? (
            <div key={c.id} className="cw-contacts-row" data-testid={`contact-edit-${c.id}`}>
              {draftInputs(editDraft, setEditDraft, 'Edit')}
              <button type="button" className="cw-btn cw-btn-primary" disabled={busy} onClick={() => void saveEdit(c.id)}>
                Save
              </button>
              <button type="button" className="cw-btn" disabled={busy} onClick={() => setEditingId(null)}>
                Cancel
              </button>
            </div>
          ) : (
            <div key={c.id} className="cw-contacts-row" data-testid={`contact-row-${c.id}`}>
              <div className="cw-contacts-main">
                <span className="cw-contacts-name">{c.name}</span>
                <span className="cw-contacts-email">
                  {c.email}
                  {c.role ? ` · ${c.role}` : ''}
                  {c.aliases ? ` · ${c.aliases}` : ''}
                </span>
              </div>
              {confirmDeleteId === c.id ? (
                <>
                  <button type="button" className="cw-btn cw-btn-primary" disabled={busy} onClick={() => void handleDelete(c.id)}>
                    Confirm delete
                  </button>
                  <button type="button" className="cw-btn" disabled={busy} onClick={() => setConfirmDeleteId(null)}>
                    Cancel
                  </button>
                </>
              ) : (
                <>
                  <button type="button" className="cw-btn" disabled={busy} onClick={() => startEdit(c)}>
                    Edit
                  </button>
                  <button type="button" className="cw-btn" disabled={busy} onClick={() => setConfirmDeleteId(c.id)}>
                    Delete
                  </button>
                </>
              )}
            </div>
          ),
        )
      )}
    </>
  );

  if (embedded) {
    return <div data-testid="contacts-view">{body}</div>;
  }
  return (
    <div className="cw-mail-page" data-testid="contacts-view">
      <header className="cw-mail-head">
        <h1>Contacts</h1>
        <span className="cw-mail-pill">Your address book</span>
      </header>
      {body}
    </div>
  );
};
