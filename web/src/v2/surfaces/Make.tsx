import { useMemo, useState } from 'react';
import { BookOpen, FolderKanban, LayoutGrid, ListChecks, MessageSquare, Plus, Search, Trash2, Users } from 'lucide-react';
import { cn } from '../lib/utils';
import { Button } from '../components/ui/button';
import { Input } from '../components/ui/input';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { go } from '../shell/routes';
import { useNavFacts } from '../shell/nav-facts';
import { surfaceVisible, type SurfaceId } from '../lib/unfinished-model';
import { useWorkspace } from '../data/workspace';
import { safeLocal } from '../../shared/safe-storage';
import '../i18n/common';
import '../i18n/shell';
import { useT } from '../i18n';

type LocalChannel = { id: string; name: string };
const CHANNELS_KEY = 'noevia.v2.simpleChannels';

function readChannels(): LocalChannel[] {
  try {
    const raw = safeLocal.getItem(CHANNELS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((x): x is LocalChannel => !!x && typeof x.id === 'string' && typeof x.name === 'string' && x.name.trim().length > 0)
      .slice(0, 12);
  } catch {
    return [];
  }
}

function writeChannels(list: LocalChannel[]): void {
  try { safeLocal.setItem(CHANNELS_KEY, JSON.stringify(list.slice(0, 12))); } catch { /* ignore */ }
}

/** Simple mode Make surface: real starter actions gated by surfaceVisible(id, useNavFacts()) + reversible local-preview channels. */
export function MakeSurface() {
  const t = useT();
  const facts = useNavFacts();
  const { projects, chats } = useWorkspace();
  const [query, setQuery] = useState('');
  const [channels, setChannels] = useState<LocalChannel[]>(readChannels);
  const [activeChannel, setActiveChannel] = useState<string | null>(null);
  const [newChannel, setNewChannel] = useState('');

  const starters = useMemo(() => {
    const all: { id: string; surface: SurfaceId; title: string; desc: string; icon: typeof MessageSquare; run: () => void }[] = [
      { id: 'chat', surface: 'chat', title: t('shell.make.starter.chatTitle'), desc: t('shell.make.starter.chatDesc'), icon: MessageSquare, run: () => go('chat') },
      { id: 'project', surface: 'projects', title: t('shell.make.starter.projectTitle'), desc: t('shell.make.starter.projectDesc'), icon: FolderKanban, run: () => go('projects') },
      { id: 'diary', surface: 'diary', title: t('shell.make.starter.diaryTitle'), desc: t('shell.make.starter.diaryDesc'), icon: BookOpen, run: () => go('diary') },
      { id: 'tasks', surface: 'agents', title: t('shell.make.starter.tasksTitle'), desc: t('shell.make.starter.tasksDesc'), icon: ListChecks, run: () => go('agents', 'tasks') },
      { id: 'spaces', surface: 'spaces', title: t('shell.make.starter.spacesTitle'), desc: t('shell.make.starter.spacesDesc'), icon: LayoutGrid, run: () => go('spaces') },
      { id: 'assistants', surface: 'assistants', title: t('shell.make.starter.assistantsTitle'), desc: t('shell.make.starter.assistantsDesc'), icon: Users, run: () => go('assistants') },
    ];
    return all.filter((item) => surfaceVisible(item.surface, facts));
  }, [t, facts]);

  const needle = query.trim().toLowerCase();
  const visibleStarters = starters.filter((s) => !needle || s.title.toLowerCase().includes(needle) || s.desc.toLowerCase().includes(needle));

  const addChannel = () => {
    const name = newChannel.trim().slice(0, 60);
    if (!name) return;
    const item: LocalChannel = { id: `ch-${Date.now()}`, name };
    const next = [...channels, item].slice(0, 12);
    setChannels(next);
    setActiveChannel(item.id);
    setNewChannel('');
    writeChannels(next);
  };

  const removeChannel = (id: string) => {
    const next = channels.filter((c) => c.id !== id);
    setChannels(next);
    if (activeChannel === id) setActiveChannel(null);
    writeChannels(next);
  };

  return (
    <SurfaceLayout title={t('shell.make.title')}>
      <Column width="page" className="py-8">
        <div data-surface="make" className="flex flex-col gap-6">
          <header className="flex flex-col gap-2">
            <h1 className="font-display text-display">{t('shell.make.title')}</h1>
            <p className="text-sm text-fg-muted">{t('shell.make.lede')}</p>
          </header>

          <label className="flex h-control items-center gap-2 rounded-md bg-field px-3 focus-within:ring-2 focus-within:ring-brand">
            <Search className="size-4 shrink-0 text-fg-subtle" aria-hidden />
            <Input
              data-make-search=""
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t('shell.make.searchPlaceholder')}
              aria-label={t('shell.make.searchPlaceholder')}
              className="h-auto bg-transparent px-0 focus-visible:ring-0"
            />
          </label>

          <section className="flex flex-col gap-3" aria-label={t('shell.make.getStarted')}>
            <h2 className="text-sm font-medium text-fg-muted">{t('shell.make.getStarted')}</h2>
            {visibleStarters.length === 0 ? (
              <p className="rounded-lg bg-surface p-4 text-sm text-fg-subtle">{t('shell.make.noMatch')}</p>
            ) : (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                {visibleStarters.map((s) => {
                  const Icon = s.icon;
                  return (
                    <button
                      key={s.id}
                      type="button"
                      data-make-card={s.id}
                      onClick={s.run}
                      className="flex min-h-touch flex-col gap-1.5 rounded-lg bg-surface p-4 text-left transition-colors duration-instant hover:bg-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-brand"
                    >
                      <span className="flex items-center gap-2 text-sm font-medium text-fg">
                        <Icon className="size-4 shrink-0 text-brand" strokeWidth={1.75} aria-hidden />
                        <span className="truncate">{s.title}</span>
                      </span>
                      <span className="text-xs text-fg-muted">{s.desc}</span>
                    </button>
                  );
                })}
              </div>
            )}
          </section>

          <section data-make-channels="" className="flex flex-col gap-3 rounded-lg bg-surface p-4" aria-label={t('shell.make.channels.title')}>
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h2 className="text-sm font-medium text-fg">{t('shell.make.channels.title')}</h2>
              <span className="rounded-full bg-field px-2.5 py-0.5 text-xs text-fg-muted">{t('shell.make.channels.previewBadge')}</span>
            </div>
            <p className="text-xs text-fg-muted">{t('shell.make.channels.hint')}</p>
            <form className="flex flex-wrap gap-2" onSubmit={(e) => { e.preventDefault(); addChannel(); }}>
              <Input
                data-make-channel-input=""
                value={newChannel}
                onChange={(e) => setNewChannel(e.target.value)}
                maxLength={60}
                placeholder={t('shell.make.channels.placeholder')}
                aria-label={t('shell.make.channels.placeholder')}
                className="min-w-0 flex-1"
              />
              <Button type="submit" size="sm" variant="secondary" data-make-channel-add="" className="phone:min-h-touch" disabled={!newChannel.trim()}>
                <Plus className="size-4" strokeWidth={1.75} aria-hidden />
                {t('shell.make.channels.add')}
              </Button>
            </form>
            {channels.length === 0 ? (
              <p className="text-xs text-fg-subtle">{t('shell.make.channels.empty')}</p>
            ) : (
              <ul className="flex flex-col gap-1.5">
                {channels.map((ch) => (
                  <li key={ch.id} className="flex items-center gap-2">
                    <button
                      type="button"
                      aria-pressed={activeChannel === ch.id}
                      onClick={() => setActiveChannel(ch.id)}
                      className={cn(
                        'flex min-h-9 phone:min-h-touch min-w-0 flex-1 items-center rounded-md px-3 text-left text-sm transition-colors duration-instant',
                        activeChannel === ch.id ? 'bg-selected font-medium text-fg ring-2 ring-brand' : 'bg-field text-fg-muted hover:bg-hover hover:text-fg',
                      )}
                    >
                      <span className="truncate">{ch.name}</span>
                    </button>
                    <Button type="button" size="icon-sm" variant="ghost" aria-label={t('shell.make.channels.remove', { name: ch.name })} onClick={() => removeChannel(ch.id)}>
                      <Trash2 className="size-4" strokeWidth={1.75} aria-hidden />
                    </Button>
                  </li>
                ))}
              </ul>
            )}
          </section>

          {(projects.length > 0 || chats.length > 0) && (
            <p className="text-xs text-fg-subtle">{t('shell.make.workspaceCounts', { chats: String(chats.length), projects: String(projects.length) })}</p>
          )}
        </div>
      </Column>
    </SurfaceLayout>
  );
}
