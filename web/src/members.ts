// A multi-repo project's members, for the views that group a thread's
// files by the member they're in (ADR 0225).

import { useQuery } from '@tanstack/react-query'
import { api } from './api'
import { keys } from './query'

/** The folders of the members of `thread`'s project, when it's a multi-repo one (ADR 0225). */
export function useMembers(thread: string): string[] | undefined {
  const threads = useQuery({ queryKey: keys.threads, queryFn: api.threads })
  const projects = useQuery({ queryKey: keys.projects, queryFn: api.projects })
  const repo = threads.data?.find((listed) => listed.id === thread)?.repo
  const members = projects.data?.find((project) => project.repo === repo)?.members
  return members && members.length > 0 ? members.map((member) => member.path) : undefined
}
