import test from 'node:test'
import assert from 'node:assert/strict'
import { buildMeetingQueue } from '../../contracts/platform/meetingQueue.js'

const task = { id: 'plate', title: 'Cut plate', projectId: 'robot', status: 'in-progress',
  priority: 'high', ownerId: 'student', assigneeIds: [], mentorId: null, dueDate: null }
const target = { kind: 'task', id: task.id }
const risk = { id: 'stock', title: 'Material missing', projectId: 'robot', category: 'help',
  status: 'open', severity: 'medium', blocksWork: true, relatedTargets: [target] }
const qa = { id: 'review', projectId: 'robot', subject: 'Inspect plate', status: 'requested',
  targetRefs: [target], requestedById: 'student', mentorId: 'reviewer' }
const student = { tasks: [task], risks: [], qaRequests: [], workLogs: [], memberId: 'student', mentor: false }

test('A student sees a blocker once and only their own remaining assignments', () => {
  const tasks = [{ ...task, isBlocked: true }, { ...task, id: 'fix' }, { ...task, id: 'other', ownerId: 'someone' }]
  const input = { ...student, tasks, risks: [{ ...risk, mitigationTaskId: 'fix' }] }
  const rows = buildMeetingQueue(input)
  assert.deepEqual(rows.map(row => [row.id, row.reason]), [['stock', 'blocked'], ['fix', 'resume']])
  assert.equal(rows[0].taskId, 'plate')
  assert.deepEqual(buildMeetingQueue({ ...input, memberId: null }), [])
  assert.deepEqual(buildMeetingQueue({ ...input, memberId: 'someone' }).map(row => row.id), ['other'])
})

test('Handoffs use the latest dated recorded note, even on ties and out-of-order logs', () => {
  const log = { taskId: task.id, notes: 'First', date: '2027-01-08' }
  const workLogs = [log, { ...log, notes: '  Check the fit  ' }, { ...log, notes: '   ' },
    { ...log, date: '2027-01-01' }, { ...log, date: null }, { ...log, recordType: 'source-evidence' }]
  assert.equal(buildMeetingQueue({ ...student, workLogs })[0].note, 'Check the fit')
})

test('Only the named reviewer gets a routed request. Team view retains all pending reviews', () => {
  const input = { ...student, mentor: true, tasks: [{ ...task, status: 'waiting-for-qa' }],
    qaRequests: [qa, { ...qa, id: 'unassigned', targetRefs: [], mentorId: null },
      { ...qa, id: 'done', status: 'complete' }] }
  const ids = memberId => buildMeetingQueue({ ...input, memberId }).map(row => row.id)
  assert.deepEqual(ids('reviewer'), ['review', 'unassigned'])
  assert.deepEqual(ids('other'), ['unassigned'])
  assert.deepEqual(ids(null), ['review', 'unassigned'])
  assert.deepEqual(ids('student'), ['review', 'unassigned'])
})

test('Filtered records leave server blocker and QA signals intact without resurrecting historical work', () => {
  const tasks = [{ ...task, isWaitingOnDependency: true }, { ...task, id: 'check', status: 'waiting-for-qa' },
    { ...task, id: 'done', status: 'complete', isBlocked: true }, { ...task, id: 'old', status: 'unrecorded' }]
  const rows = buildMeetingQueue({ ...student, tasks, risks: [{ ...risk, status: 'resolved' }] })
  assert.deepEqual(rows.map(row => [row.id, row.urgent]), [['plate', true], ['check', false]])
})
