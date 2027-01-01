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
  on('command.list', () => ({ value: [{ name: 'compact', description: 'Make it shorter', source: 'built-in' }] }) as never)
  on('prompt.submit', (_, e) => ({ text: e.text }))
  on('command.run', () => ({ text: 'ok' }))
  on('classic.PermissionRequest', () => ({}))
  on('classic.SessionStart', () => ({}))
  const told = () => sent.split('\n').filter(Boolean).map(line => JSON.parse(line))

  await $.session.start(START)
  await clock.advance(10)
  expect(started).toEqual(['gossip-mcp', 'session', '--data-dir', '/home/me/.emacs.d/gossip'])
  expect(told()).toMatchObject([{ is: 'takes' }, { is: 'past', rows: [{ text: 'Hi' }] }, { is: 'commands', all: [['compact', 'Make it shorter']] }])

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
  const { rows } = JSON.parse(sent.join('').split('\n')[1]!)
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
  expect(sent.splice(0).map(s => JSON.parse(s))).toEqual([{ is: 'takes' }])
  await clock.advance(200)
  expect(sent.map(s => JSON.parse(s))).toEqual([{ is: 'text', text: 'one two' }])
})

// A helper that says what it is told to, in pieces as they come.
function helper(on: any) {
  const pieces: string[] = []
  const told: any[] = []
  let more = () => {}
  on('process.open', () => ({ value: { pid: 1 } }))
  on('process.hookEnv', () => ({ value: {} }))
  on('process.send', (_: unknown, e: { text: string }) => {
    told.push(...e.text.split('\n').filter(Boolean).map(line => JSON.parse(line)))
    return { value: undefined }
  })
  on('process.read', async () => {
    while (!pieces.length) await new Promise<void>(done => (more = done))
    return { value: { stream: 'stdout', text: pieces.shift()! } }
  })
  on('session.messages', () => ({ value: [] }))
  on('session.start', () => ({ cwd: '/x' }))
  return { told, say: (piece: string) => (pieces.push(piece), more()) }
}

test('what was written in gossip goes in as if it was typed', async ($, on) => {
  const clock = mock.clock(on)
  const { told, say } = helper(on)
  const went: unknown[] = []
  on('prompt.submit', (_, e) => {
    went.push([e.text, e.origin])
    return e.text === 'Too late' ? { drop: 'the prompt was removed from the queue before it ran' } : { text: e.text }
  })
  on('command.run', (_, e, next) => {
    went.push([e.command, e.args])
    // With no answer here it fails, as a command that there isn't.
    return e.command === 'nosuch' ? next(e) : { text: 'ok' }
  })
  await $.session.start(START)
  await clock.advance(10)
  told.length = 0
  const orders = [
    { do: 'say', n: 1, text: 'Two\nlines 😀' },
    { do: 'run', n: 2, command: 'rename', args: 'lake' },
    { do: 'say', n: 3, text: 'Too late' },
    { do: 'run', n: 4, command: 'nosuch', args: '' },
  ]
  // It comes in pieces, and not by the line.
  const all = orders.map(o => JSON.stringify(o) + '\n').join('') + 'no order\n'
  for (let i = 0; i < all.length; i += 50) say(all.slice(i, i + 50))
  await clock.advance(50)
  expect(went).toEqual([
    ['Two\nlines 😀', { kind: 'plugin', name: 'gossip', asUser: true }],
    ['rename', 'lake'],
    ['Too late', { kind: 'plugin', name: 'gossip', asUser: true }],
    ['nosuch', ''],
  ])
  const of = (n: number) => told.filter(e => e.n === n)
  expect([of(1), of(2)]).toEqual([[{ is: 'in', n: 1 }], [{ is: 'in', n: 2 }]])
  expect(told.filter(e => e.is === 'session')).toEqual([{ is: 'session', name: 'lake' }])
  expect(of(3)).toEqual([{ is: 'out', n: 3, why: 'the prompt was removed from the queue before it ran' }])
  expect(of(4)).toMatchObject([{ is: 'out', n: 4 }])
  expect(of(4)[0].why).toContain('command.run')
  // And it goes on.
  say('{"do":"say","n":5,"text":"Still there?"}\n')
  await clock.advance(10)
  expect(of(5)).toEqual([{ is: 'in', n: 5 }])
})

test('what is written after a command goes in after it', async ($, on) => {
  const clock = mock.clock(on)
  const { told, say } = helper(on)
  const went: string[] = []
  const done: (() => void)[] = []
  on('prompt.submit', (_, e) => {
    went.push(e.text)
    return { text: e.text }
  })
  on('command.run', async (_, e) => {
    went.push(`/${e.command}`)
    await new Promise<void>(go => done.push(go))
    return { text: 'ok' }
  })
  await $.session.start(START)
  await clock.advance(10)
  say('{"do":"say","n":1,"text":"One"}\n{"do":"run","n":2,"command":"clear","args":""}\n{"do":"say","n":3,"text":"Two"}\n{"do":"say","n":4,"text":"Three"}\n{"do":"run","n":5,"command":"b","args":""}\n{"do":"say","n":6,"text":"Four"}\n')
  await clock.advance(50)
  expect(went).toEqual(['One', '/clear'])
  done.shift()!()
  await clock.advance(50)
  expect(went).toEqual(['One', '/clear', 'Two', 'Three', '/b'])
  done.shift()!()
  await clock.advance(50)
  expect(went.at(-1)).toBe('Four')
  expect(told.filter(e => e.is === 'in').map(e => e.n)).toEqual([1, 2, 3, 4, 5, 6])
})

test('a turn that is stopped takes its commands with it, and Claude is told', async ($, on) => {
  const clock = mock.clock(on)
  const { told, say } = helper(on)
  const done: unknown[] = []
  on('turn.start', (_, e) => ({ turnId: e.turnId }))
  on('turn.complete', () => ({ text: '' }) as never)
  on('session.append', (_, e, next) => {
    if (e.door === 'note') done.push(JSON.stringify(e.message.content))
    return next(e)
  })
  on('turn.abort', (_, e) => {
    done.push(e.turnId)
    return { value: undefined }
  })
  on('tool.call', (_, e) => {
    done.push(e)
    return { result: {}, text: '' } as never
  })
  await $.session.start(START)
  await clock.advance(10)
  say('{"do":"stop"}\n')
  await clock.advance(10)
  expect(done).toEqual([])
  expect(told.at(-1)).toEqual({ is: 'stopped', why: 'no turn is running' })

  await $.turn.start({ text: 'x', turnId: 't1' })
  await $.turn.start({ text: 'x', turnId: 't2', agentId: 'a' })
  // Whoever presses it twice means it once.
  say('{"do":"stop"}\n{"do":"stop"}\n')
  await clock.advance(10)
  expect(done).toHaveLength(2)
  expect(told.filter(e => e.is === 'stopped')).toHaveLength(1)
  expect(done[0]).toContain('The user interrupted you')
  expect(done[1]).toBe('t1')
  const row = (id: string) => ({
    door: 'tool-result',
    uuid: id,
    origin: { kind: 'tool', tool: 'Bash' },
    message: { type: 'user', content: [{ type: 'tool_result', tool_use_id: id, content: `built\nCommand running in background with ID: ${id}. Output is being written to: /x` }] },
  })
  await $.session.append(row('b1') as never)
  await $.session.append(row('b2') as never)
  // An agent in the background goes on, and so does what it runs.
  await $.session.append({ ...row('b9'), agentId: 'a' } as never)
  await $.turn.complete({ turnId: 't1', answer: '', isAborted: true, reason: 'aborted', durationMs: 1 } as never)
  await clock.advance(10)
  expect(done.slice(2)).toMatchObject([{ tool: 'TaskStop', task_id: 'b1' }, { tool: 'TaskStop', task_id: 'b2' }])
  expect(told.filter(e => e.is === 'stopped' && !e.why)).toHaveLength(1)

  // The next prompt goes in at once: pressing it again was not about that.
  await $.turn.start({ text: 'next', turnId: 't3' })
  await clock.advance(400)
  say('{"do":"stop"}\n')
  await clock.advance(900)
  say('{"do":"stop"}\n')
  await clock.advance(10)
  expect(done).toHaveLength(4)
  await clock.advance(1000)
  say('{"do":"stop"}\n')
  await clock.advance(10)
  expect(done.at(-1)).toBe('t3')
  await $.turn.complete({ turnId: 't3', answer: '', isAborted: true, reason: 'aborted', durationMs: 1 } as never)
  await clock.advance(1500)
  done.splice(4)

  // What goes to the background by itself later stays there.
  await $.session.append(row('b3') as never)
  say('{"do":"stop"}\n')
  await clock.advance(10)
  expect(done).toHaveLength(4)
  expect(told.at(-1)).toEqual({ is: 'stopped', why: 'no turn is running' })
})
