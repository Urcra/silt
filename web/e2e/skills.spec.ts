import { execFileSync } from 'node:child_process'
import { mkdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'
import { type Fixture, SILT, runFixture, teardown } from './fixture'

test('thread skills lead to project sources and a persistent switch for Silt tools', async ({ page }) => {
  const { url, thread, work, siltHome } = JSON.parse(runFixture('fixture.sh', { ...process.env, FAKE_SKILLS: '1' })) as Fixture
  try {
    for (const [location, body] of [
      ['repo', 'Review the patch.'],
      ['home', 'Review the draft.'],
    ] as const) {
      const dir = join(work, location, '.agents/skills/review')
      mkdirSync(dir, { recursive: true })
      writeFileSync(join(dir, 'SKILL.md'), `---\nname: review\ndescription: Check a change before it lands.\n---\n${body}`)
    }
    const load = () =>
      execFileSync(SILT, ['mcp', '--thread', thread, '--checkout', join(work, 'repo')], {
        env: { ...process.env, HOME: join(work, 'home'), SILT_HOME: siltHome },
        encoding: 'utf8',
        input:
          '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"silt_use_skill","arguments":{"name":"review"}}}\n',
      })
    await page.setViewportSize({ width: 1440, height: 900 })
    await page.goto(url)
    await page.goto(new URL(`/t/${thread}`, url).href)
    await page.getByRole('tab', { name: 'Details' }).click()
    const usage = page.getByRole('region', { name: 'skills', exact: true })
    await expect(usage).toContainText('review')
    await expect(usage).toContainText('1 load')
    await expect(usage).toContainText('check-style')
    await expect(usage).toContainText('1 file read')
    await usage.getByRole('link', { name: 'Manage skills' }).click()
    await expect(page.getByText('2 sources')).toBeVisible()
    await page.getByRole('searchbox', { name: 'Search skills' }).fill('review')
    await page.getByRole('button', { name: 'View review' }).click()
    const viewer = page.getByRole('dialog', { name: 'review' })
    await expect(viewer).toContainText('Review the patch.')
    await page.setViewportSize({ width: 390, height: 844 })
    await expect(viewer.getByLabel('Skill source')).toBeInViewport()
    await viewer.getByLabel('Skill source').selectOption('1')
    await expect(viewer).toContainText('Review the draft.')
    await page.keyboard.press('Escape')
    await page.setViewportSize({ width: 1440, height: 900 })
    const toggle = page.getByRole('switch', { name: 'Enable review' })
    expect(load()).toContain('Review the patch.')
    await toggle.click()
    await expect(toggle).not.toBeChecked()
    await page.reload()
    await page.getByLabel('Filter skills').selectOption('disabled')
    await expect(toggle).toBeVisible()
    await expect(toggle).not.toBeChecked()
    expect(load()).toContain('no skill named review')
    await toggle.click()
    await expect(toggle).toBeHidden()
    expect(load()).toContain('Review the patch.')
  } finally {
    teardown(SILT, work, [siltHome])
  }
})
