import { useMemo, useState } from 'react';
import { BookOpen, FolderKanban, LayoutGrid, ListChecks, MessageSquare, Search, Users } from 'lucide-react';
import { Input } from '../components/ui/input';
import { Column, SurfaceLayout } from '../shell/SurfaceLayout';
import { go } from '../shell/routes';
import { useNavFacts } from '../shell/nav-facts';
import { surfaceVisible, type SurfaceId } from '../lib/unfinished-model';
import { useWorkspace } from '../data/workspace';
import {
  createAgentChannel,
  deleteAgentChannel,
  isValidChannelName,
  useAgentChannels,
} from '../data/agents-channels';
import '../i18n/common';
import '../i18n/shell';
import { useT } from '../i18n';

/** Simple mode Make surface: real starter actions gated by surfaceVisible(id, useNavFacts()) + shared Agents #Channels. */
export function MakeSurface() {
  const t = useT();
  const facts = useNavFacts();
  const { projects, chats } = useWorkspace();
  const { channels, allowed: chAllowed, error: chLoadError } = useAgentChannels();
  const [query, setQuery] = useState('');
  const [newChannel, setNewChannel] = useState('');
  const [chBusy, setChBusy] = useState(false);
  const [chError, setChError] = useState<string | null>(null);
  const [confirmDel, setConfirmDel] = useState<string | null>(null);

  const createChannel = async () => {
    const name = newChannel.trim();
    if (!isValidChannelName(name)) return;
    setChBusy(true);
    setChError(null);
    try {
      await createAgentChannel(name);
      setNewChannel('');
    } catch {
      setChError(t('shell.make.channelsCreateError'));
    } finally {
      setChBusy(false);
    }
  };

  const removeChannel = async (id: string) => {
    setChBusy(true);
    setChError(null);
    try {
      await deleteAgentChannel(id);
      setConfirmDel(null);
    } catch {
      setChError(t('shell.make.channelsDeleteError'));
    } finally {
      setChBusy(false);
    }
  };
  const visibleChError = chError ?? (chLoadError ? t('shell.make.channelsLoadError') : null);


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



          {(projects.length > 0 || chats.length > 0) && (
            <p className="text-xs text-fg-subtle">{t('shell.make.workspaceCounts', { chats: String(chats.length), projects: String(projects.length) })}</p>
          )}

          {chAllowed && (
          <section data-make-channels="" className="flex flex-col gap-3" aria-label={t('shell.make.channelsTitle')}>
            <h2 className="text-sm font-medium text-fg-muted">{t('shell.make.channelsTitle')}</h2>
            <form
              className="flex flex-wrap items-center gap-2"
              onSubmit={(e) => {
                e.preventDefault();
                void createChannel();
              }}
            >
              <Input
                data-channel-input=""
                maxLength={40}
                value={newChannel}
                onChange={(e) => setNewChannel(e.target.value)}
                placeholder={t('shell.make.channelsPlaceholder')}
                aria-label={t('shell.make.channelsPlaceholder')}
                className="min-w-48 flex-1"
              />
              <button type="submit" data-channel-create="" disabled={chBusy || !isValidChannelName(newChannel)} className="btn sm">
                {t('shell.make.channelsCreate')}
              </button>
            </form>
            {visibleChError && (
              <p role="alert" data-channel-error="" className="text-xs text-danger">{visibleChError}</p>
            )}
            {channels.length === 0 ? (
              <p data-channels-empty="" className="rounded-lg bg-surface p-4 text-sm text-fg-subtle">{t('shell.make.channelsEmpty')}</p>
            ) : (
              <ul data-channels-list="" className="flex flex-col gap-2">
                {channels.map((ch) => (
                  <li key={ch.id} data-channel-item={ch.id} className="flex items-center justify-between gap-2 rounded-lg bg-surface px-3 py-2 text-sm">
                    <span className="truncate font-medium text-fg">#{ch.name}</span>
                    {confirmDel === ch.id ? (
                      <span className="flex items-center gap-2">
                        <button type="button" data-channel-confirm-delete={ch.id} disabled={chBusy} onClick={() => void removeChannel(ch.id)} className="btn sm danger">
                          {t('shell.make.channelsConfirmDelete')}
                        </button>
                        <button type="button" onClick={() => setConfirmDel(null)} className="btn sm ghost">
                          {t('shell.make.channelsCancel')}
                        </button>
                      </span>
                    ) : (
                      <button type="button" data-channel-delete={ch.id} onClick={() => setConfirmDel(ch.id)} className="btn sm ghost">
                        {t('shell.make.channelsDelete')}
                      </button>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </section>
          )}

        </div>
      </Column>
    </SurfaceLayout>
  );
}
