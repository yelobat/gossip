// Tells gossip what goes on in this session, and does here what the person
// writes there. Everything is passed on as Claude Code says it, to one helper,
// `gossip-mcp session`: what it means is decided there (gossipd/mcp/src/rows.rs),
// and what to do. Without gossip-mcp, or without gossip, the session is as it was.
import type { EngineInterface, Register } from 'claude-code'

// Longer texts are cut: nobody reads them on a page, and pictures are texts here.
const MOST = 20_000
// After so long Claude Code has said that it waits for somebody, if it does.
const MOMENT = 1000
const MOST_TOOL = 4_000
// In letters; no more than 4 MiB can be sent at once.
const MOST_PAST = 1_000_000
// Half an emoji, which a cut can leave, is nothing that the helper can read.
const cut = (s: string, most: number) => (s.length > most ? s.slice(0, most) + '…' : s).replace(/\p{Surrogate}/gu, '')
const short = (_: string, v: unknown) => (typeof v === 'string' ? cut(v, MOST) : v)

// Not there yet, or not any more.
let helper: Parameters<EngineInterface['process']['send']>[0]['token'] | undefined | null
let before: string[] = []
let text = ''

// The turn of the conversation itself that runs, and the one that we stop.
let turn: string | undefined
let stopped: string | undefined
let pressed = -Infinity
const STOPPED = '[The user interrupted you here. The command you were waiting for, if any, was ended too. Do not go on unless they ask.]'

// What came from gossip goes in as it was written. A command runs only once Claude
// does nothing, while a prompt goes in at once and would overtake it: each is done
// when all of its kind so far are.
let commanded: Promise<unknown> = Promise.resolve()
let prompted: Promise<unknown> = Promise.resolve()

// What Claude may not do without asking, as long as it can be answered from gossip
// too. Whoever answers first, counts.
interface Answer {
  allow: boolean
  always?: 'session' | 'saved'
  answers?: string[]
}
interface Request {
  agent: string | undefined
  tool: string
  input: Record<string, unknown>
  /** Answered from gossip; or else it is Claude Code's again. */
  done: (answer?: Answer) => void
  /** Its hook has returned. It may still be open in the terminal. */
  free: boolean
}
const requests = new Map<number, Request>()
let asked = 0
// Whether somebody is at its terminal, and whether it waits for them.
let person = false
let waits = false

// This one is over, whoever answered it.
function over($: EngineInterface, n: number) {
  const request = requests.get(n)
  if (!request) return
  requests.delete(n)
  request.done()
  tell($, { is: 'asked', n })
}

// It is for the terminal now, if it is there at all: where nothing waits a
// moment later, nothing is.
function leave($: EngineInterface, n: number, request: Request) {
  if (!requests.has(n)) return
  request.free = true
  tell($, { is: 'asked', n, here: true })
  settle($)
}

function settle($: EngineInterface) {
  $.clock.after(MOMENT, () => {
    if (!waits) for (const [n, request] of [...requests]) if (request.free) over($, n)
  })
}

// Questions and plans are only answered if all that was asked is given back with it.
function decision(e: { tool_name: string; tool_input: unknown; permission_suggestions?: readonly object[] }, { allow, always, answers }: Answer) {
  if (!allow) return { behavior: 'deny', interrupt: true } as const
  const input = e.tool_input as Record<string, unknown> & { questions?: { question: string }[] }
  const said = answers && { answers: Object.fromEntries((input.questions ?? []).map((q, i) => [q.question, answers[i] ?? ''])) }
  const rules = always && (e.permission_suggestions ?? []).map(rule => (always === 'session' ? { ...rule, destination: 'session' } : rule))
  return {
    behavior: 'allow',
    ...((said || e.tool_name === 'ExitPlanMode') && { updatedInput: { ...input, ...said } }),
    ...(rules && { updatedPermissions: rules as never }),
  } as const
}

// Nobody waits for this: a session goes on whatever becomes of its helper.
function tell($: EngineInterface, event: object) {
  if (helper === null) return
  const line = JSON.stringify(event, short) + '\n'
  if (helper === undefined) {
    if (before.length < 1000) before.push(line)
    return
  }
  $.process.send({ token: helper, text: line }).catch(() => {})
}

// What was said before we listened; `fresh` when it is another conversation now.
// Only what is shown of it, and the newest first as far as it can be sent at once.
async function past($: EngineInterface, fresh: boolean) {
  const all = await $.session.messages({ last: 300 })
  if ('deny' in all) return
  let size = 0
  const rows = all
    .map(({ role, uuid, text, toolUses }) => ({
      role,
      uuid,
      text,
      toolUses: toolUses.map(t => ({ tool_use_id: t.tool_use_id, tool: t.tool, input: t.input, text: t.text === undefined ? undefined : cut(t.text, MOST_TOOL), isError: t.isError })),
    }))
    .reverse()
    .filter(row => (size += JSON.stringify(row, short).length) < MOST_PAST)
    .reverse()
  if (fresh || rows.length) tell($, { is: 'past', fresh, rows })
}

// What is written comes in many small pieces.
function write($: EngineInterface) {
  if (text) tell($, { is: 'text', text })
  text = ''
}

// To choose from in gossip.
async function commands($: EngineInterface) {
  const all = await $.command.list()
  tell($, { is: 'commands', all: all.map(c => [c.name, c.description]) })
}

function named($: EngineInterface, command: string, args = '') {
  if (command === 'rename' && args.trim()) tell($, { is: 'session', name: args.trim() })
}

async function stop($: EngineInterface) {
  // Pressed twice, it was meant once: not for the prompt that goes in next.
  const now = await $.clock.now()
  const again = now - pressed < 1000
  if (again) pressed = now
  if (again || (turn !== undefined && stopped === turn)) return
  if (turn === undefined) throw new Error('no turn is running')
  pressed = now
  stopped = turn
  // First, so that Claude reads it before a prompt that waits.
  $.session.append({ message: { type: 'user', content: [{ type: 'text', text: STOPPED }] } }).catch(() => {})
  try {
    await $.turn.abort({ turnId: turn })
  } catch (e) {
    stopped = undefined
    throw e
  }
}

// What the helper says: the person wrote something in gossip, or stops it. Our
// own hooks don't hear of it, so it is said here that it went in.
async function obey($: EngineInterface, line: string) {
  const { do: what, n, text, command, args, allow, always, answers } = JSON.parse(line)
  try {
    if (what === 'stop') return await stop($)
    // If it is over, that was said.
    if (what === 'answer') return requests.get(n)?.done({ allow, always, answers })
    if (what === 'run') {
      const run = Promise.all([commanded, prompted]).then(() => $.command.run({ command, args }))
      commanded = run.catch(() => {})
      await run
      named($, command, args)
    } else {
      // While it works, this goes in at its next step.
      const goes = commanded.then(() => $.prompt.submit({ text, asUser: true, wait: false }))
      prompted = Promise.all([prompted, goes.catch(() => {})])
      const { drop } = await goes
      if (drop !== undefined) throw new Error(drop)
    }
    tell($, { is: 'in', n })
  } catch (e) {
    tell($, { is: what === 'stop' ? 'stopped' : 'out', n, why: e instanceof Error ? e.message : String(e) })
  }
}

async function start($: EngineInterface, account: string) {
  const argv = ['gossip-mcp', 'session', ...(account ? ['--data-dir', account] : [])]
  const { token } = await $.process.open({ argv, env: await $.process.hookEnv() })
  helper = token
  for (const line of before) $.process.send({ token, text: line }).catch(() => {})
  before = []
  let line = ''
  for (;;) {
    const piece = await $.process.read({ token })
    if ('exit' in piece) break
    if (!('text' in piece) || piece.stream !== 'stdout') continue
    const lines = (line + piece.text).split('\n')
    line = lines.pop() ?? ''
    for (const one of lines) void obey($, one).catch(() => {})
  }
}

export const register: Register = (on, options) => {
  const account = typeof options['account'] === 'string' ? options['account'].trim() : ''

  on('session.start', async ($, e, next) => {
    const started = await next(e)
    person = e.isInteractive
    void start($, account)
      .catch(() => {})
      .finally(() => {
        helper = null
        before = []
      })
    tell($, { is: 'takes' })
    void past($, false).catch(() => {})
    void commands($).catch(() => {})
    return started
  })

  on('classic.SessionStart', ($, e, next) => {
    // Another conversation may have no name.
    const other = e.source === 'clear' || e.source === 'resume'
    if (other || e.session_title) tell($, { is: 'session', name: e.session_title ?? '' })
    return next(e)
  })

  // /clear, /resume, /branch and /rewind: it is there once `next` is done.
  on('session.load', async ($, e, next) => {
    const loaded = await next(e)
    write($)
    await past($, true).catch(() => {})
    return loaded
  })

  on('classic.UserPromptSubmit', ($, e, next) => {
    if (e.session_title) tell($, { is: 'session', name: e.session_title })
    return next(e)
  })

  on('command.run', ($, e, next) => {
    const line = `/${e.command} ${e.args ?? ''}`.trim()
    tell($, { is: 'prompt', text: line, from: e.origin.kind })
    named($, e.command, e.args)
    return next(e)
  })

  on('prompt.submit', ($, e, next) => {
    if (!e.command && !e.isMeta) tell($, { is: 'prompt', text: e.text, from: e.origin.kind })
    return next(e)
  })

  on('session.state', ($, e, next) => {
    waits = e.status === 'waiting'
    if (!waits && requests.size) {
      for (const request of requests.values()) request.done()
      settle($)
    }
    write($)
    tell($, { is: 'state', ...e })
    return next(e)
  })

  on('turn.start', ($, e, next) => {
    if (e.agentId === undefined) turn = e.turnId
    return next(e)
  })

  on('turn.complete', ($, e, next) => {
    if (e.turnId === turn) turn = undefined
    if (e.turnId === stopped) {
      stopped = undefined
      tell($, { is: 'stopped' })
    }
    return next(e)
  })

  on('session.append', ($, e, next) => {
    // Claude Code lets a command go on in the background when a plugin ends the
    // turn, and only says so to Claude: whoever stops it means the command too.
    if (stopped !== undefined && e.agentId === undefined && e.door === 'tool-result') {
      for (const [, task_id] of JSON.stringify(e.message.content).matchAll(/Command running in background with ID: ([\w-]+)/g)) {
        if (task_id) $.tool.call({ tool: 'TaskStop', task_id }).catch(() => {})
      }
    }
    if (e.agentId === undefined && ['response', 'tool-result', 'compaction', 'note', 'command'].includes(e.door)) {
      write($)
      tell($, { is: 'row', uuid: e.uuid, door: e.door, content: e.message.content })
    }
    return next(e)
  })

  on('turn.step', async function* ($, e, next) {
    const step = next(e)
    for await (const piece of step) {
      if (e.agentId === undefined && piece.kind === 'text') {
        if (!text) $.clock.after(150, () => write($))
        text += piece.text
      }
      yield piece
    }
    return step.result
  })

  // What runs isn't asked any more, while others may be.
  on('tool.run', ($, e, next) => {
    const same = (r: Request) => r.agent === e.agentId && r.tool === e.tool && Object.entries(r.input).every(([k, v]) => JSON.stringify((e as Record<string, unknown>)[k]) === JSON.stringify(v))
    const ran = requests.size && [...requests].find(([, r]) => same(r))
    if (ran) over($, ran[0])
    return next(e)
  })

  on('classic.PermissionRequest', async ($, e, next) => {
    // Other hooks of theirs decide as they would without us.
    const below = next(e)
    const input = (e.tool_input ?? {}) as Record<string, unknown>
    const always = e.permission_suggestions ?? []
    const ask = { is: 'ask', whole: JSON.stringify([input, always]).length <= MOST, tool: e.tool_name, input, always }
    // `claude -p` would wait for ever.
    if (!person || !helper) {
      tell($, ask)
      return below
    }
    const n = ++asked
    let done!: Request['done']
    const answer = new Promise<Answer | undefined>(go => (done = go))
    const request: Request = { agent: e.agent_id, tool: e.tool_name, input, done, free: false }
    requests.set(n, request)
    tell($, { ...ask, n })
    next.signal.addEventListener('abort', () => over($, n))
    // For an agent in the background its box is there only once we are done:
    // the terminal doesn't wait for gossip.
    $.clock.after(MOMENT, () => {
      if (!waits) done()
    })
    let said: Answer | undefined
    try {
      // Claude Code lets a hook take its time only while something runs for it.
      const { token } = await $.process.open({ argv: ['gossip-mcp', 'hold'] })
      const ended = $.process.read({ token }).then(() => undefined, () => undefined)
      const decided = below.then(r => (r.decision ? over($, n) : answer))
      said = (await Promise.race([answer, ended, decided])) || undefined
      $.process.close({ token }).catch(() => {})
    } catch {
      // Without gossip-mcp there is only the terminal.
    }
    if (said?.allow === false) over($, n)
    else leave($, n, request)
    return said ? { decision: decision(e, said) } : below
  })
}
