import { afterEach, describe, expect, it, vi } from 'vitest'
import { api, type CloudLaunch } from './api'
import { NO_CLOUD_CHOICE, cloudSays, cloudStart } from './cloud'

afterEach(() => vi.restoreAllMocks())

describe('cloudStart', () => {
  const launch = {} as CloudLaunch

  it('starts Claude Code with claude --cloud', async () => {
    const claude = vi.spyOn(api, 'cloudStart').mockResolvedValue(launch)
    await cloudStart(NO_CLOUD_CHOICE, '/w/silt', 'tidy')
    expect(claude).toHaveBeenCalledWith('/w/silt', 'tidy')
  })

  it('starts Codex with codex exec --cloud, in the environment named if any', async () => {
    const start = vi.spyOn(api, 'cloudStart').mockResolvedValue(launch)
    const on = { ...NO_CLOUD_CHOICE, on: 'codex' as const }
    await cloudStart(on, '/w', 't')
    await cloudStart({ ...on, environment: ' env_1 ' }, '/w', 't')
    expect(start.mock.calls).toEqual([
      ['/w', 't', 'codex', undefined],
      ['/w', 't', 'codex', 'env_1'],
    ])
  })

  it("starts Antigravity in the project chosen, and the machine's own when a name is left empty", async () => {
    const agy = vi.spyOn(api, 'antigravityRemoteStart').mockResolvedValue(launch)
    const on = { ...NO_CLOUD_CHOICE, on: 'antigravity' as const }
    await cloudStart({ ...on, project: 'named', name: ' Silt nightly ' }, '/w', 't')
    await cloudStart({ ...on, project: 'new', name: 'ignored' }, '/w', 't')
    await cloudStart({ ...on, project: 'named', name: ' ' }, '/w', 't')
    expect(agy.mock.calls).toEqual([
      ['/w', 't', 'Silt nightly', false],
      ['/w', 't', null, true],
      ['/w', 't', null, false],
    ])
  })
})

it('says that Antigravity runs are not recorded', () => {
  expect(cloudSays({ ...NO_CLOUD_CHOICE, on: 'antigravity' })).toContain("can't record it yet")
  expect(cloudSays(NO_CLOUD_CHOICE)).toContain('records into a thread')
  expect(cloudSays({ ...NO_CLOUD_CHOICE, on: 'codex' })).toContain('the branch it pushes')
})
