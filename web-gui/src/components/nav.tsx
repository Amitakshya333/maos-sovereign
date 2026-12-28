import React from 'react';
import type { ActiveView } from '../types';
import {
  ActivityIcon,
  ApprovalsIcon,
  ArtifactsIcon,
  ChatIcon,
  CockpitIcon,
  ContactsIcon,
  CoworkersIcon,
  EvidenceIcon,
  FilesIcon,
  InboxIcon,
  KnowledgeIcon,
  LibraryIcon,
  MailIcon,
  MemoryIcon,
  ModelsIcon,
  MonitorIcon,
  RoutinesIcon,
  SettingsIcon,
  SystemIcon,
  TerminalIcon,
  VaultIcon,
} from './icons';

export interface ViewNavItem {
  id: ActiveView;
  label: string;
  shortLabel: string;
  group: 'Operations' | 'Intelligence' | 'Governance';
  shortcut: string;
  icon: React.ReactNode;
}

export const VIEW_NAV_ITEMS: readonly ViewNavItem[] = [
  { id: 'ring', label: 'Coworkers', shortLabel: 'Coworkers', group: 'Operations', shortcut: 'Alt+1', icon: <CoworkersIcon size={18} /> },
  { id: 'code', label: 'Code', shortLabel: 'Code', group: 'Operations', shortcut: 'Alt+2', icon: <TerminalIcon size={18} /> },
  { id: 'inbox', label: 'Inbox', shortLabel: 'Inbox', group: 'Operations', shortcut: 'Alt+3', icon: <InboxIcon size={18} /> },
  { id: 'approvals', label: 'Approvals Queue', shortLabel: 'Approvals', group: 'Governance', shortcut: '', icon: <ApprovalsIcon size={18} /> },
  { id: 'routines', label: 'Routines', shortLabel: 'Routines', group: 'Operations', shortcut: 'Alt+4', icon: <RoutinesIcon size={18} /> },
  { id: 'mail', label: 'Mail', shortLabel: 'Mail', group: 'Operations', shortcut: 'Alt+5', icon: <MailIcon size={18} /> },
  { id: 'contacts', label: 'Contacts', shortLabel: 'Contacts', group: 'Operations', shortcut: '', icon: <ContactsIcon size={18} /> },
  { id: 'library', label: 'Files', shortLabel: 'Files', group: 'Intelligence', shortcut: 'Alt+6', icon: <FilesIcon size={18} /> },
  { id: 'vault', label: 'Company vault', shortLabel: 'Vault', group: 'Intelligence', shortcut: '', icon: <VaultIcon size={18} /> },
  { id: 'memory', label: 'Memory', shortLabel: 'Memory', group: 'Intelligence', shortcut: '', icon: <MemoryIcon size={18} /> },
  { id: 'knowledge', label: 'Search', shortLabel: 'Search', group: 'Intelligence', shortcut: '', icon: <KnowledgeIcon size={18} /> },
  { id: 'audit', label: 'Activity', shortLabel: 'Activity', group: 'Governance', shortcut: 'Alt+7', icon: <ActivityIcon size={18} /> },
  { id: 'models', label: 'Models & VRAM', shortLabel: 'Models', group: 'Intelligence', shortcut: '', icon: <ModelsIcon size={18} /> },
  { id: 'monitor', label: 'Network Monitor', shortLabel: 'Network', group: 'Governance', shortcut: '', icon: <MonitorIcon size={18} /> },
  { id: 'artifacts', label: 'Artifacts Store', shortLabel: 'Artifacts', group: 'Governance', shortcut: '', icon: <ArtifactsIcon size={18} /> },
  { id: 'evidence', label: 'Evidence Workbench', shortLabel: 'Evidence', group: 'Operations', shortcut: '', icon: <EvidenceIcon size={18} /> },
  { id: 'cockpit', label: 'Agent Cockpit', shortLabel: 'Cockpit', group: 'Operations', shortcut: '', icon: <CockpitIcon size={18} /> },
  { id: 'chat', label: 'Chat', shortLabel: 'Chat', group: 'Operations', shortcut: '', icon: <ChatIcon size={18} /> },
  { id: 'settings', label: 'Settings', shortLabel: 'Settings', group: 'Governance', shortcut: 'Ctrl+,', icon: <SettingsIcon size={18} /> },
];

export type PlaceId =
  | 'coworkers'
  | 'code'
  | 'inbox'
  | 'routines'
  | 'mail'
  | 'library'
  | 'system'
  | 'settings';

export interface PlaceTab {
  id: ActiveView;
  label: string;
  devOnly?: boolean;
}

export interface PlaceGroup {
  id: PlaceId;
  testId: ActiveView;
  label: string;
  shortcut: string;
  defaultView: ActiveView;
  tabs: readonly PlaceTab[];
  extraViews?: readonly ActiveView[];
  icon: React.ReactNode;
}

export const PLACE_GROUPS: readonly PlaceGroup[] = [
  {
    id: 'coworkers',
    testId: 'ring',
    label: 'Coworkers',
    shortcut: 'Alt+1',
    defaultView: 'ring',
    tabs: [{ id: 'ring', label: 'Coworkers' }],
    extraViews: ['create-coworker', 'onboarding'],
    icon: <CoworkersIcon size={18} />,
  },
  {
    id: 'code',
    testId: 'code',
    label: 'Code',
    shortcut: 'Alt+2',
    defaultView: 'code',
    tabs: [{ id: 'code', label: 'Code' }],
    icon: <TerminalIcon size={18} />,
  },
  {
    id: 'inbox',
    testId: 'inbox',
    label: 'Inbox',
    shortcut: 'Alt+3',
    defaultView: 'inbox',
    tabs: [
      { id: 'inbox', label: 'Inbox' },
      { id: 'approvals', label: 'Approvals' },
    ],
    icon: <InboxIcon size={18} />,
  },
  {
    id: 'routines',
    testId: 'routines',
    label: 'Routines',
    shortcut: 'Alt+4',
    defaultView: 'routines',
    tabs: [{ id: 'routines', label: 'Routines' }],
    icon: <RoutinesIcon size={18} />,
  },
  {
    id: 'mail',
    testId: 'mail',
    label: 'Mail',
    shortcut: 'Alt+5',
    defaultView: 'mail',
    tabs: [
      { id: 'mail', label: 'Mail' },
      { id: 'contacts', label: 'Contacts' },
    ],
    icon: <MailIcon size={18} />,
  },
  {
    id: 'library',
    testId: 'library',
    label: 'Library',
    shortcut: 'Alt+6',
    defaultView: 'library',
    tabs: [
      { id: 'library', label: 'Files' },
      { id: 'vault', label: 'Company vault' },
      { id: 'memory', label: 'Memory' },
      { id: 'knowledge', label: 'Search' },
    ],
    icon: <LibraryIcon size={18} />,
  },
  {
    id: 'system',
    testId: 'audit',
    label: 'System',
    shortcut: 'Alt+7',
    defaultView: 'audit',
    tabs: [
      { id: 'audit', label: 'Activity' },
      { id: 'models', label: 'Models' },
      { id: 'monitor', label: 'Network' },
      { id: 'artifacts', label: 'Artifacts' },
      { id: 'evidence', label: 'Evidence', devOnly: true },
      { id: 'cockpit', label: 'Cockpit', devOnly: true },
      { id: 'chat', label: 'Chat', devOnly: true },
    ],
    icon: <SystemIcon size={18} />,
  },
];

export const SETTINGS_PLACE: PlaceGroup = {
  id: 'settings',
  testId: 'settings',
  label: 'Settings',
  shortcut: 'Ctrl+,',
  defaultView: 'settings',
  tabs: [{ id: 'settings', label: 'Settings' }],
  icon: <SettingsIcon size={18} />,
};

export function getVisiblePlaces(ringAvailable: boolean, codeAvailable: boolean): PlaceGroup[] {
  return PLACE_GROUPS.filter((place) => {
    if (place.id === 'coworkers' && !ringAvailable) return false;
    if (place.id === 'code' && !codeAvailable) return false;
    return true;
  });
}

export function getPlaceForView(view: ActiveView): PlaceGroup {
  if (view === 'settings') return SETTINGS_PLACE;
  for (const place of PLACE_GROUPS) {
    if (place.tabs.some((tab) => tab.id === view)) return place;
    if (place.extraViews?.includes(view)) return place;
  }
  return PLACE_GROUPS[0];
}

export function getVisibleTabsForPlace(
  place: PlaceGroup,
  developerMode: boolean,
  ringAvailable: boolean,
  codeAvailable: boolean,
): PlaceTab[] {
  return place.tabs.filter((tab) => {
    if (tab.devOnly && !developerMode) return false;
    if (tab.id === 'ring' && !ringAvailable) return false;
    if (tab.id === 'code' && !codeAvailable) return false;
    return true;
  });
}

export function getPlaceBreadcrumbLabel(view: ActiveView): string {
  return getPlaceForView(view).label.toLowerCase();
}
