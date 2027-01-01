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
    if (e.text.length > 4 * 1024 * 1024) throw new Error('too much at once')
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
  // The emoji is two letters, and the cut is between them.
  await $.classic.PermissionRequest({ tool_name: 'Bash', tool_input: { command: 'x'.repeat(19_999) + '😀'.repeat(9) } })
  await $.command.run({ command: 'rename', args: 'engine', origin: { kind: 'plugin', name: 'x' }, presentation: { isFullscreen: false, columns: 80 } })
  await clock.advance(10)
  const [ask, prompt, name] = told()
  expect(ask).toMatchObject({ is: 'ask', tool: 'Bash' })
  expect(ask.input.command).toBe('x'.repeat(19_999) + '…')
  expect(prompt).toMatchObject({ is: 'prompt', text: '/rename engine', from: 'plugin' })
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

test('a long history is made to fit', async ($, on) => {
  const clock = mock.clock(on)
  const sent: string[] = []
  const row = (i: number) => ({
    role: 'assistant' as const,
    uuid: `${i}`,
    text: 'x'.repeat(5000),
    toolUses: [{ tool_use_id: `t${i}`, tool: 'Read', input: {}, text: 'y'.repeat(50_000), result: 'y'.repeat(50_000) }],
  })
  on('process.open', () => ({ value: { pid: 1 } }))
  on('process.send', (_, e) => {
    if (e.text.length > 4 * 1024 * 1024) throw new Error('too much at once')
    sent.push(e.text)
    return { value: undefined }
  })
  on('process.read', () => new Promise(() => {}))
  on('process.hookEnv', () => ({ value: {} }))
  on('session.messages', () => ({ value: Array.from({ length: 300 }, (_, i) => row(i)) }))
  on('session.start', () => ({ cwd: '/x' }))
  await $.session.start(START)
  await clock.advance(10)
  const { rows } = JSON.parse(sent.join(''))
  expect(rows.at(-1).uuid).toBe('299')
  expect(rows.length).toBeGreaterThan(50)
  expect(rows.at(-1).toolUses).toEqual([{ tool_use_id: 't299', tool: 'Read', input: {}, text: 'y'.repeat(4000) + '…' }])
})

test('what is written is passed on a little later, all at once', async ($, on) => {
  const clock = mock.clock(on)
  const sent: string[] = []
  on('process.open', () => ({ value: { pid: 1 } }))
  on('process.send', (_, e) => {
    sent.push(e.text)
    return { value: undefined }
  })
  on('process.read', () => new Promise(() => {}))
  on('process.hookEnv', () => ({ value: {} }))
  on('session.messages', () => ({ value: [] }))
  on('session.start', () => ({ cwd: '/x' }))
  on('turn.step', async function* () {
    yield { kind: 'text', index: 0, text: 'one ' } as const
    yield { kind: 'text', index: 0, text: 'two' } as const
    return { turnId: 't', index: 0, answer: 'one two', toolUses: [], usage: null, stopReason: null } as never
  })
  await $.session.start(START)
  await clock.advance(10)
  let seen = ''
  for await (const piece of $.turn.step({ turnId: 't', index: 0, model: 'haiku', messageCount: 1 })) {
    if (piece.kind === 'text') seen += piece.text
  }
  expect(seen).toBe('one two')
  expect(sent).toEqual([])
  await clock.advance(200)
  expect(sent.map(s => JSON.parse(s))).toEqual([{ is: 'text', text: 'one two' }])
})
