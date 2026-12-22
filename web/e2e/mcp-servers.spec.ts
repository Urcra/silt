import { expect, test } from '@playwright/test'
import { SILT, fixture } from './fixture'

test('Settings › Plugins adds a local MCP server, sets a tool’s rule on its page and removes it (ADR 0224)', async ({ page }) => {
  const { url, thread } = fixture()
  await page.goto(url)
  await page.goto(`${new URL(url).origin}/settings/plugins`)
  const plugins = page.getByRole('region', { name: 'Plugins', exact: true })
  await expect(plugins.getByRole('tab', { name: /MCP servers/ })).toHaveAttribute('aria-selected', 'true')
  await expect(plugins).toContainText('Add an MCP server to give your agents its tools')

  await plugins.getByRole('button', { name: 'Add a server' }).click()
  const adding = page.getByRole('dialog', { name: 'Add an MCP server' })
  // Silt's own history server, run by the fixture's binary, stands in for any local server.
  await adding.getByLabel('URL or command').fill(`${SILT} mcp --thread ${thread}`)
  await adding.getByRole('textbox', { name: 'name', exact: true }).fill('history')
  await adding.getByText('As you, outside the sandbox').click()
  await expect(adding).toContainText('It can read your files and reach anything you can')
  await adding.getByRole('button', { name: 'Start it and list its tools' }).click()
  await expect(adding.getByLabel('its tools')).toContainText('silt_history_search')
  await adding.getByRole('switch', { name: 'Off by default' }).click()
  await adding.getByRole('button', { name: 'Add history' }).click()
  await expect(adding).toBeHidden()

  const row = plugins.getByRole('group', { name: 'history' })
  await expect(row).toContainText('Local')
  await expect(row).toContainText('runs as you')
  await expect(row.getByRole('button', { pressed: true })).toHaveCount(1)

  await expect(row.getByText('Off by default')).toBeVisible()
  await row.getByRole('link', { name: 'Settings for history' }).click()
  await expect(page.getByRole('switch', { name: 'Off by default' })).toBeChecked()
  const tools = page.getByRole('region', { name: 'Tools' })
  const rule = tools.getByLabel('silt_history_search: when an agent calls it')
  await expect(rule).toHaveValue('allow')
  await rule.selectOption('never')
  await page.reload()
  await expect(rule).toHaveValue('never')

  await page.getByRole('button', { name: 'Remove history' }).click()
  await expect(plugins).toContainText('Add an MCP server to give your agents its tools')
})

test('Settings › Plugins keeps sandbox extensions on a tab of their own, in the address', async ({ page }) => {
  const { url } = fixture()
  await page.goto(url)
  await page.goto(`${new URL(url).origin}/settings/plugins`)
  const plugins = page.getByRole('region', { name: 'Plugins', exact: true })
  await plugins.getByRole('tab', { name: /Sandbox extensions/ }).click()
  await expect(page).toHaveURL(/kind=extensions/)
  await expect(plugins.getByRole('button', { name: 'Add from git…' })).toBeVisible()
  await page.reload()
  await expect(plugins.getByRole('tab', { name: /Sandbox extensions/ })).toHaveAttribute('aria-selected', 'true')
})
