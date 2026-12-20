import { useEffect, useState } from 'react';
import { ChevronDown, Sparkles } from 'lucide-react';
import type { Project } from '../../shared/types';
import { Badge } from '../components/ui/badge';
import { Button } from '../components/ui/button';
import { Card, CardHeader, CardTitle } from '../components/ui/card';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible';
import { cn } from '../lib/utils';
import { useWorkspace } from '../data/workspace';
import { useProjectSkills } from '../data/project-skills';
import '../i18n/projects';
import { useT } from '../i18n';
import { SKILL_EXAMPLE, SKILL_LIMIT, canToggle, isOn, needsReview, originText, problemText, skillStatus, toolsNote, type ProjectSkill } from '../lib/skills-model';

function SkillRow({ skill, busy, recovery, onChoose }: { skill: ProjectSkill; busy: boolean; recovery: boolean; onChoose: (enabled: boolean) => void }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const on = isOn(skill);
  const problem = problemText(skill);
  const origin = originText(skill.origin);
  return (
    <li className="border-t border-border py-2 first:border-t-0" data-skill={skill.file}>
      <Collapsible open={open} onOpenChange={setOpen}>
        <CollapsibleTrigger className="flex w-full min-w-0 items-center gap-2 rounded-sm text-left text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
          <ChevronDown className={cn('size-4 shrink-0 text-fg-subtle transition-transform duration-sm ease-standard motion-reduce:transition-none', open ? undefined : '-rotate-90')} strokeWidth={1.75} aria-hidden />
          <span className="min-w-0 flex-1 truncate font-medium">{skill.name || skill.file}</span>
          <Badge variant={on && !skill.scripts?.length ? 'success' : 'outline'} className="max-w-48 shrink truncate">{skillStatus(skill)}</Badge>
        </CollapsibleTrigger>
        <CollapsibleContent className="mt-2 flex min-w-0 flex-col gap-2 pl-6 text-sm">
          {skill.description && <p className="break-words text-fg-muted">{skill.description}</p>}
          <p className="break-all text-xs text-fg-subtle">{skill.file} · {t('projects.skill.version', { version: skill.version || t('projects.skill.notGiven') })} · {t('projects.skill.fingerprint', { hash: skill.hash.slice(0, 12) })}</p>
          {origin && <p className="text-xs text-fg-subtle">{origin}</p>}
          {!!skill.scripts?.length && <p role="note" className="text-xs text-fg-muted">{t(on ? 'projects.skill.scriptsNoteOn' : 'projects.skill.scriptsNoteOff', { scripts: skill.scripts.join(', ') })}</p>}
          {problem && <p role="alert" className="text-xs text-danger">{problem}</p>}
          {skill.missingTools.length > 0 && <p className="text-xs text-fg-muted">{toolsNote(skill.missingTools)}</p>}
          <pre aria-label={t('projects.skill.tells', { file: skill.file })} tabIndex={0} className="max-h-60 overflow-auto whitespace-pre-wrap break-words rounded-sm bg-bg p-2 font-mono text-xs">{skill.content}</pre>
          <div>
            <Button size="sm" variant={on ? 'secondary' : 'brand'} disabled={busy || !canToggle(skill, recovery)} onClick={() => onChoose(!on)}>{on ? t('projects.skill.disable') : t('projects.skill.enable')}</Button>
          </div>
          <p className="text-xs text-fg-subtle">{t('projects.skill.onlyInstructions')}</p>
        </CollapsibleContent>
      </Collapsible>
    </li>
  );
}

/** D11: the project's instruction skills: see each, read what it tells the assistant, switch it on or off. Open to anyone who can open the project
 *  (as in classic). A skill only becomes usable in chat after it is switched on; the chat's skill picker reads the same list. */
export function SkillsCard({ project, onFiles }: { project: Project; onFiles?: (files: string[]) => void }) {
  const t = useT();
  const { refresh } = useWorkspace();
  const { skills, error, busy, recovery, choose, retry } = useProjectSkills(project.id, project.updatedAt || 0, refresh);
  const list = skills ?? [];
  useEffect(() => { onFiles?.(list.map((s) => s.file)); }, [skills]); // eslint-disable-line react-hooks/exhaustive-deps -- reported when the list changes
  return (
    <Card aria-label={t('projects.skill.cardAria')}>
      <CardHeader><CardTitle className="flex items-center gap-2"><Sparkles className="size-4 text-brand" strokeWidth={1.75} aria-hidden /> {t('projects.skill.title')}</CardTitle>{skills && <Badge variant="outline">{list.length}</Badge>}</CardHeader>
      <p className="text-xs text-fg-subtle">{t('projects.skill.intro')}</p>
      {needsReview(list) && <p role="status" className="text-sm text-fg-muted">{t('projects.skill.needReview')}</p>}
      {error && <p role="alert" className="text-sm text-danger">{error}</p>}
      {recovery && <div><Button size="sm" variant="secondary" disabled={busy !== null} onClick={() => void retry()}>{t('projects.skill.reload')}</Button></div>}
      {skills && list.length === 0 && (
        <Collapsible>
          <CollapsibleTrigger className="group/how flex items-center gap-1 rounded-sm text-sm text-fg-muted hover:text-fg focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"><ChevronDown className="size-4 -rotate-90 transition-transform duration-sm ease-standard motion-reduce:transition-none group-data-[state=open]/how:rotate-0" strokeWidth={1.75} aria-hidden /> {t('projects.skill.howToAdd')}</CollapsibleTrigger>
          <CollapsibleContent className="mt-2 flex flex-col gap-2 text-sm text-fg-muted">
            <p>{t('projects.skill.write')}</p>
            <pre className="overflow-auto whitespace-pre-wrap break-words rounded-sm bg-bg p-2 font-mono text-xs">{SKILL_EXAMPLE}</pre>
            <p className="text-xs text-fg-subtle">{t('projects.skill.toolboxes', { limit: SKILL_LIMIT })}</p>
          </CollapsibleContent>
        </Collapsible>
      )}
      {list.length > 0 && <ul aria-label={t('projects.skill.listAria')} className="flex flex-col">{list.map((s) => <SkillRow key={s.file} skill={s} busy={busy !== null} recovery={recovery} onChoose={(enabled) => void choose(s, enabled)} />)}</ul>}
    </Card>
  );
}
