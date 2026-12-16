import { execFileSync } from 'node:child_process'
import { rmSync } from 'node:fs'
import { join } from 'node:path'
import { expect, test } from '@playwright/test'
import { SILT, pick, runFixture } from './fixture'

interface Fixture {
  url: string
  siltHome: string
  work: string
}

let fixture: Fixture

test.beforeAll(() => {
  fixture = JSON.parse(runFixture('research-fixture.sh') || '{}') as Fixture
})

test.afterAll(() => {
  execFileSync(SILT, ['daemon', 'stop'], {
    env: { ...process.env, SILT_HOME: fixture.siltHome, HOME: join(fixture.work, 'home') },
  })
  rmSync(fixture.work, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 })
})

test("Deep research is added from the + menu, as a chip in the composer's own row, and removed there (ADR 0164)", async ({
  page,
}) => {
  await page.goto(fixture.url)
  const form = page.getByRole('form', { name: 'new thread' })
  await expect(form.getByTestId('deep-research-chip')).toHaveCount(0)
  await form.getByRole('button', { name: 'add to the prompt' }).click()
  await page.getByRole('menuitem', { name: 'Deep research' }).click()

  // Beside the agent's chips under the box, not over its text.
  const chip = form.getByTestId('deep-research-chip')
  await expect(chip).toBeVisible()
  await expect(form.getByLabel('first prompt')).toHaveAttribute('placeholder', /research/)
  await expect(async () => {
    // Read in one go: the form is centred, and moves as the page around it settles.
    const [box, text, agent] = await form.evaluate((form) =>
      ['[data-testid="deep-research-chip"]', 'textarea', '[aria-label="agent to start"]'].map((selector) => {
        const { top, bottom } = form.querySelector(selector)!.getBoundingClientRect()
        return { top, bottom }
      }),
    )
    expect(box.top).toBeGreaterThan(text.bottom)
    expect(Math.abs((box.top + box.bottom) / 2 - (agent.top + agent.bottom) / 2)).toBeLessThan(6)
  }).toPass()

  const trigger = chip.getByRole('button', { name: 'deep research: Standard' })
  await trigger.click()
  const panel = page.getByRole('dialog', { name: 'deep research' })
  await panel.getByRole('radio', { name: /Thorough/ }).click()
  await expect(chip.getByRole('button', { name: 'deep research: Thorough' })).toBeVisible()
  // A run needs something to read: the last source stays on.
  await panel.getByRole('checkbox', { name: 'Web' }).uncheck()
  await panel.getByRole('checkbox', { name: 'Past reports' }).uncheck()
  await expect(panel.getByRole('checkbox', { name: 'Repository' })).toBeDisabled()
  // The panel opens clear of its chip, which says what was chosen.
  const [chipBox, panelBox] = [await chip.boundingBox(), await panel.boundingBox()]
  expect(panelBox!.y + panelBox!.height).toBeLessThanOrEqual(chipBox!.y)
  await page.keyboard.press('Escape')
  await expect(panel).toBeHidden()

  // The menu says it's on, and takes it off again as the chip's × does.
  await form.getByRole('button', { name: 'add to the prompt' }).click()
  await page.getByRole('menuitem', { name: 'Deep research' }).click()
  await expect(chip).toHaveCount(0)
  await form.getByRole('button', { name: 'add to the prompt' }).click()
  await page.getByRole('menuitem', { name: 'Deep research' }).click()
  await chip.getByRole('button', { name: 'Remove deep research' }).click()
  await expect(chip).toHaveCount(0)
  await expect(form.getByLabel('first prompt')).not.toHaveAttribute('placeholder', /research/)
})

test('a research question is planned, investigated and written up as a report that opens (ADR 0164)', async ({ page }) => {
  await page.goto(fixture.url)
  const form = page.getByRole('form', { name: 'new thread' })
  await pick(form, 'agent to start', { label: 'Fake agent' })
  await form.getByRole('button', { name: 'add to the prompt' }).click()
  await page.getByRole('menuitem', { name: 'Deep research' }).click()
  const chip = form.getByTestId('deep-research-chip')
  await chip.getByRole('button', { name: /^deep research/ }).click()
  const panel = page.getByRole('dialog', { name: 'deep research' })
  await panel.getByRole('radio', { name: /Quick/ }).click()
  await panel.getByRole('checkbox', { name: 'Web' }).uncheck()
  await page.keyboard.press('Escape')
  await form.getByLabel('first prompt').fill('How does this repository start up?')
  await form.getByLabel('first prompt').press('Enter')

  // The plan waits for the person, in the thread and in Needs you.
  const plan = page.getByTestId('research-plan-card')
  await expect(plan).toBeVisible()
  await expect(plan).toContainText('How does this repository start up?')
  await expect(page.getByRole('navigation', { name: 'projects' })).toContainText('Needs you')
  // The planner worked in a thread of its own: the conversation holds the run's card, not its prompts.
  await expect(page.getByText("Silt's Deep Research Planner")).toHaveCount(0)
  await expect(page.getByRole('navigation', { name: 'projects' }).getByText('Research planner')).toHaveCount(0)
  await expect(plan.getByLabel('Sub-question 1 text')).toHaveValue(/How does this repository start up\?/)
  await plan.getByRole('button', { name: 'Start research' }).click()

  const card = page.getByTestId('research-progress-card')
  await expect(card).toHaveAttribute('data-stage', 'done')
  // Done, the report's own card names it; how the run went unfolds.
  await expect(card.getByRole('list', { name: 'Workers' })).toHaveCount(0)
  await card.getByRole('button', { name: 'How the run went' }).click()
  await expect(card.getByRole('list', { name: 'Workers' }).getByRole('listitem')).toHaveCount(1)
  // Its workers' and writer's threads stay under the run, out of the lists.
  await expect(page.getByRole('navigation', { name: 'projects' }).getByText(/^Research/)).toHaveCount(0)

  await card.getByRole('button', { name: 'Open report' }).click()
  await expect(page.getByTestId('report-view')).toBeVisible()
  await expect(page.getByTestId('report-view')).toContainText('How does this repository start up?')

  // The report is the thread's own artifact, there after a reload with no agent ever run in the thread.
  await page.reload()
  await expect(page.getByText(/Report · v1/).first()).toBeVisible()
  await expect(page.getByTestId('research-progress-card')).toBeVisible()
})
