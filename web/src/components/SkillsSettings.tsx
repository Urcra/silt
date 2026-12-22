import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate, useSearch } from '@tanstack/react-router'
import { useState } from 'react'
import { api, type SkillView } from '../api'
import { keys, message } from '../query'
import { SETTINGS_HEADING } from '../settingsContext'
import { Dialog, Input, Select, Switch, Tag } from '../ui'

const scopes: Record<string, string> = {
  silt: 'Project · .silt',
  project: 'Project · .agents',
  personal: 'Personal',
  builtin: 'Built in',
}

function SkillViewer({ repo, copies, close }: { repo: string; copies: SkillView[]; close: () => void }) {
  const [index, setIndex] = useState(0)
  const skill = copies[index] ?? copies[0]!
  const file = useQuery({
    queryKey: [...keys.skills, repo, skill.path],
    queryFn: () => api.skills(repo, skill.path),
  })
  return (
    <Dialog open wide title={skill.name} onClose={close}>
      <div className="flex flex-col gap-3 text-xs">
        {copies.length > 1 && (
          <>
            <p>The first copy takes priority. Select another source to compare instructions.</p>
            <Select aria-label="Skill source" value={index} onChange={(event) => setIndex(Number(event.target.value))}>
              {copies.map((copy, i) => (
                <option key={copy.path} value={i}>
                  {scopes[copy.scope]} · {copy.path}
                </option>
              ))}
            </Select>
          </>
        )}
        <p className="font-mono wrap-anywhere text-fg-2">{skill.path}</p>
        <div className="flex flex-wrap gap-2">
          <Tag tone="accent">{scopes[skill.scope]}</Tag>
          {!skill.enabled ? (
            <Tag>Disabled</Tag>
          ) : index > 0 ? (
            <Tag>Overridden</Tag>
          ) : (
            <>
              <Tag>{skill.model_invocable ? 'Agent can invoke' : 'Hidden from agent list'}</Tag>
              <Tag>{skill.user_invocable ? 'Slash command' : 'No slash command'}</Tag>
            </>
          )}
        </div>
        {file.isPending && <p>Reading SKILL.md…</p>}
        {file.error && <p className="text-danger">{message(file.error)}</p>}
        {file.data &&
          (file.data[0]?.source != null ? (
            <pre
              tabIndex={0}
              className="max-h-[55vh] overflow-auto rounded-md border border-line bg-bg p-3 font-mono leading-relaxed wrap-anywhere whitespace-pre-wrap"
            >
              {file.data[0].source}
            </pre>
          ) : (
            <p>This file is no longer available.</p>
          ))}
      </div>
    </Dialog>
  )
}

export function SkillsSettings() {
  const navigate = useNavigate()
  const { repo: requested } = useSearch({ strict: false }) as { repo?: string }
  const projects = useQuery({ queryKey: keys.projects, queryFn: api.projects })
  const clones = new Map(projects.data?.filter((p) => p.clone).map((p) => [p.repo, p.name]))
  const repo = requested && clones.has(requested) ? requested : ''
  const [search, setSearch] = useState('')
  const [filter, setFilter] = useState('')
  const [viewing, setViewing] = useState<string>()
  const queries = useQueryClient()
  const catalog = useQuery({ queryKey: [...keys.skills, repo], queryFn: () => api.skills(repo) })
  const change = useMutation({
    mutationFn: ({ name, enabled }: { name: string; enabled: boolean }) => api.setSkill(name, enabled),
    onSuccess: () => queries.invalidateQueries({ queryKey: keys.skills }),
  })
  const grouped = new Map<string, SkillView[]>()
  for (const skill of catalog.data ?? []) {
    const copies = grouped.get(skill.name)
    if (copies) copies.push(skill)
    else grouped.set(skill.name, [skill])
  }
  // Put the project and personal skills ahead of Silt's bundled collection.
  const order = Object.keys(scopes)
  const all = [...grouped.values()].sort((a, b) => order.indexOf(a[0]!.scope) - order.indexOf(b[0]!.scope))
  const disabled = all.filter(([skill]) => !skill!.enabled).length
  const term = search.trim().toLowerCase()
  const shown = all.filter((copies) => {
    const skill = copies[0]!
    if (filter === 'disabled' ? skill.enabled : filter && !copies.some((copy) => copy.scope === filter)) return false
    return copies.some((copy) => [copy.name, copy.description, copy.path].some((text) => text.toLowerCase().includes(term)))
  })
  const selected = viewing && grouped.get(viewing)
  return (
    <section aria-label="Skills" className="flex flex-col gap-3">
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <h2 className={SETTINGS_HEADING}>Skills</h2>
        {catalog.data && (
          <span className="text-xs text-fg-2">
            {all.length - disabled} enabled · {disabled} disabled
          </span>
        )}
      </div>
      <p className="text-sm text-fg-2">
        Choose a project to include its skills alongside your personal skills and the ones Silt provides for web sessions. Select
        a skill to read its instructions.
      </p>
      <Select
        aria-label="Project for skills"
        value={repo}
        onChange={(event) => {
          setFilter('')
          void navigate({
            to: '/settings/$section',
            params: { section: 'skills' },
            search: { repo: event.target.value || undefined },
          })
        }}
      >
        <option value="">Personal and built-in skills</option>
        {[...clones].map(([id, name]) => (
          <option key={id} value={id}>
            {name} · {id}
          </option>
        ))}
      </Select>
      {projects.error && <p className="text-xs text-danger">{message(projects.error)}</p>}
      <div className="flex flex-wrap gap-2">
        <Input
          type="search"
          aria-label="Search skills"
          placeholder="Search names, descriptions and paths"
          value={search}
          onChange={(event) => setSearch(event.target.value)}
          className="min-w-0 flex-1 basis-56"
        />
        <Select aria-label="Filter skills" value={filter} onChange={(event) => setFilter(event.target.value)}>
          <option value="">All skills ({all.length})</option>
          {Object.entries(scopes).map(([id, title]) => {
            const count = all.filter((copies) => copies.some((copy) => copy.scope === id)).length
            return count || filter === id ? (
              <option key={id} value={id}>
                {title} ({count})
              </option>
            ) : null
          })}
          <option value="disabled">Disabled ({disabled})</option>
        </Select>
      </div>
      <p className="text-xs leading-relaxed text-fg-2">
        Switches apply to all copies of a skill across projects on this machine. Agents may still read files independently or
        remember earlier instructions.
      </p>
      {(catalog.error || change.error) && (
        <p role="alert" className="text-sm text-danger">
          {message(catalog.error ?? change.error)}
        </p>
      )}
      {catalog.isPending && <p className="text-sm text-fg-2">Looking for skills…</p>}
      {catalog.data && !shown.length && <p className="text-sm text-fg-2">No skills match these filters.</p>}
      {!!shown.length && (
        <ul className="divide-y divide-line-subtle overflow-hidden rounded-md border border-line bg-elevated">
          {shown.map((copies) => {
            const skill = copies[0]!
            return (
              <li key={skill.name} className="flex items-start gap-2 pr-2">
                <button
                  type="button"
                  aria-label={`View ${skill.name}`}
                  onClick={() => setViewing(skill.name)}
                  className="min-w-0 flex-1 px-4 py-3 text-left hover:bg-surface-2"
                >
                  <span className="flex flex-wrap items-center gap-2">
                    <span className="font-mono text-sm font-medium wrap-anywhere">{skill.name}</span>
                    <Tag tone={skill.scope === 'builtin' ? 'neutral' : 'accent'}>{scopes[skill.scope]}</Tag>
                    {copies.length > 1 && <Tag>{copies.length} sources</Tag>}
                    {!skill.enabled && <Tag>Disabled</Tag>}
                  </span>
                  {skill.description && (
                    <span className="mt-1 line-clamp-2 text-xs leading-relaxed wrap-anywhere text-fg-2">{skill.description}</span>
                  )}
                </button>
                <div className="pt-1 md:pt-3">
                  <Switch
                    label={`Enable ${skill.name}`}
                    on={skill.enabled}
                    disabled={change.isPending}
                    onChange={(enabled) => change.mutate({ name: skill.name, enabled })}
                  />
                </div>
              </li>
            )
          })}
        </ul>
      )}
      {selected && <SkillViewer key={repo + viewing} repo={repo} copies={selected} close={() => setViewing(undefined)} />}
    </section>
  )
}
