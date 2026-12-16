import { describe, expect, it } from 'vitest'
import type { McpServer } from './api'
import { agentNameOk, guessName, targetOf, words } from './mcpServers'

describe('Add a server', () => {
  it('offers a name from the host or the package', () => {
    expect(guessName('https://api.elevenlabs.io/v1/mcp')).toBe('elevenlabs')
    expect(guessName('https://mcp.linear.app/mcp')).toBe('linear')
    expect(guessName('http://localhost:8080/mcp')).toBe('localhost')
    expect(guessName('npx -y @playwright/mcp@0.0.41')).toBe('playwright')
    expect(guessName('npx -y @upstash/context7-mcp')).toBe('context7')
    expect(guessName('uvx blender-mcp')).toBe('blender')
    expect(guessName('/usr/local/bin/mcp-server-git --repo .')).toBe('git')
    expect(guessName('')).toBe('')
  })

  it('reads a command line as its words, a quoted one whole', () => {
    expect(words(`silt mcp --thread "a b" 'c'`)).toEqual(['silt', 'mcp', '--thread', 'a b', 'c'])
  })

  it('writes a server back as the line that starts it', () => {
    const server = { command: 'node', args: ['a b.js', '--x'], url: null } as unknown as McpServer
    expect(targetOf(server)).toBe('node "a b.js" --x')
  })

  it('takes only the names every agent CLI takes, and not Silt’s own', () => {
    expect(agentNameOk('elevenlabs')).toBe(true)
    expect(agentNameOk('pages only')).toBe(false)
    expect(agentNameOk('silt')).toBe(false)
    expect(agentNameOk('computer')).toBe(false)
  })
})
