import { expect, mock, test } from 'claude-code/testing'

const ACCOUNT = { options: { account: '/home/me/.emacs.d/gossip' } }
const START = { cwd: '/x', surface: 'terminal', isInteractive: true } as const

test('what happens goes to the helper as it happened', ACCOUNT, async ($, on) => {
  const clock = mock.clock(on)
  let started: readonly string[] = []
  let sent = ''
  on('process.open', (_, e) => {
    started = e.argv
    return { value: { pid: 1 } }
  })
  on('process.send', (_, e) => {
    sent += e.text
    return { value: undefined }
  })
  on('process.read', () => new Promise(() => {}))
  on('process.hookEnv', () => ({ value: { CLAUDE_CODE_SESSION_ID: 's-1' } }))
  let said = 'Hi'
  on('session.messages', () => ({ value: [{ role: 'user', text: said, uuid: 'a', toolUses: [] }] }))
  // Only Claude Code itself may answer that it was done.
  on('session.load', () => {
    said = 'After'
    return { skip: 'a test' }
  })
  on('session.start', () => ({ cwd: '/x' }))
  on('prompt.submit', (_, e) => ({ text: e.text }))
  on('command.run', () => ({ text: 'ok' }))
  on('classic.PermissionRequest', () => ({}))
  on('classic.SessionStart', () => ({}))
  const told = () => sent.split('\n').filter(Boolean).map(line => JSON.parse(line))

  await $.session.start(START)
  await clock.advance(10)
  expect(started).toEqual(['gossip-mcp', 'session', '--data-dir', '/home/me/.emacs.d/gossip'])
  expect(told()[0]).toMatchObject({ is: 'past', rows: [{ text: 'Hi' }] })

  sent = ''
  await $.classic.PermissionRequest({ tool_name: 'Bash', tool_input: { command: 'x'.repeat(30_000) } })
  await $.command.run({ command: 'rename', args: 'engine', origin: { kind: 'composer' }, presentation: { isFullscreen: false, columns: 80 } })
  await clock.advance(10)
  const [ask, prompt, name] = told()
  expect(ask).toMatchObject({ is: 'ask', tool: 'Bash' })
  expect(ask.input.command.length).toBe(20_000)
  expect(prompt).toMatchObject({ is: 'prompt', text: '/rename engine' })
  expect(name).toEqual({ is: 'session', name: 'engine' })

  // Another conversation: read once it is there, not before.
  sent = ''
  said = 'Before'
  await $.classic.SessionStart({ source: 'resume', session_title: 'rowing' })
  await $.session.load({ id: 's-2' })
  await clock.advance(10)
  expect(told()).toMatchObject([
    { is: 'session', name: 'rowing' },
    { is: 'past', fresh: true, rows: [{ text: 'After' }] },
  ])
})

test('without gossip-mcp a session is as it was', async ($, on) => {
  mock.clock(on)
  on('process.open', () => {
    throw new Error('no such program')
  })
  on('session.start', () => ({ cwd: '/x' }))
  on('session.messages', () => ({ value: [] }))
  on('classic.PermissionRequest', () => ({}))
  await $.session.start(START)
  expect(await $.classic.PermissionRequest({ tool_name: 'Bash', tool_input: { command: 'ls' } })).toEqual({})
})
