// Contacts manager: caller-scoped search/add/edit/delete over /api/ring/contacts.
// Reused standalone (#/contacts), as a Mail tab, and in Settings -> People -> Contacts.
import React, { useCallback, useEffect, useState } from 'react';
import { useSession } from '../api/sessionStore';
import {
  Badge,
  Button,
  EmptyState,
  ErrorState,
  Input,
  PageFrame,
  Skeleton,
} from '../components/kit';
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
      <Input
        type="text"
        value={draft.name}
        onChange={(e) => setDraft((d) => ({ ...d, name: e.target.value }))}
        placeholder="Name"
        aria-label={`${prefix} contact name`}
      />
      <Input
        type="email"
        mono
        value={draft.email}
        onChange={(e) => setDraft((d) => ({ ...d, email: e.target.value }))}
        placeholder="name@maos.local"
        aria-label={`${prefix} contact email`}
      />
      <Input
        type="text"
        value={draft.role}
        onChange={(e) => setDraft((d) => ({ ...d, role: e.target.value }))}
        placeholder="Role (optional)"
        aria-label={`${prefix} contact role`}
      />
      <Input
        type="text"
        value={draft.aliases}
        onChange={(e) => setDraft((d) => ({ ...d, aliases: e.target.value }))}
        placeholder="Aliases, comma separated"
        aria-label={`${prefix} contact aliases`}
      />
    </>
  );

  const body = (
    <div className="cw-contacts-embedded">
      <div className="cw-mail-form-row">
        <Input
          className="cw-mail-search"
          type="search"
          value={q}
          onChange={(e) => setQ(e.target.value)}
          placeholder="Search contacts…"
          aria-label="Search contacts"
          testId="contacts-search"
        />
      </div>
      <div className="cw-mail-form-row" data-testid="contacts-add-form">
        {draftInputs(addDraft, setAddDraft, 'New')}
        <Button variant="primary" size="sm" disabled={busy} onClick={() => void handleAdd()}>
          Add contact
        </Button>
      </div>
      {error && (
        <ErrorState
          title="Could not update contacts"
          message={error}
          onRetry={() => void load()}
        />
      )}
      {note && (
        <div className="cw-mail-meta-line" role="status">
          {note}
        </div>
      )}
      {loading && contacts.length === 0 ? (
        <Skeleton variant="rows" rows={4} />
      ) : contacts.length === 0 ? (
        <EmptyState title="No contacts yet" description="Add a contact using the form above." />
      ) : (
        <div className="cw-contacts-list">
          {contacts.map((c) =>
            editingId === c.id ? (
              <div key={c.id} className="cw-contacts-row" data-testid={`contact-edit-${c.id}`}>
                {draftInputs(editDraft, setEditDraft, 'Edit')}
                <Button
                  variant="primary"
                  size="sm"
                  disabled={busy}
                  onClick={() => void saveEdit(c.id)}
                >
                  Save
                </Button>
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={busy}
                  onClick={() => setEditingId(null)}
                >
                  Cancel
                </Button>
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
                    <Button
                      variant="danger"
                      size="sm"
                      disabled={busy}
                      onClick={() => void handleDelete(c.id)}
                    >
                      Confirm delete
                    </Button>
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={busy}
                      onClick={() => setConfirmDeleteId(null)}
                    >
                      Cancel
                    </Button>
                  </>
                ) : (
                  <>
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={busy}
                      onClick={() => startEdit(c)}
                    >
                      Edit
                    </Button>
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={busy}
                      onClick={() => setConfirmDeleteId(c.id)}
                    >
                      Delete
                    </Button>
                  </>
                )}
              </div>
            ),
          )}
        </div>
      )}
    </div>
  );

  if (embedded) {
    return <div data-testid="contacts-view">{body}</div>;
  }
  return (
    <PageFrame
      title="Contacts"
      subtitle="Your caller-scoped address book."
      actions={<Badge tone="muted">Your address book</Badge>}
      testId="contacts-view"
    >
      {body}
    </PageFrame>
  );
};
