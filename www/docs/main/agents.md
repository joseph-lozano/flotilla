# Agents working together

An agent can hand work to other agents: a review by another model, a second opinion, or a task that needs a machine of its own. You ask for it in plain words, and the answers come back to your thread.

## Three ways to hand off

The first is built into Claude Code. The other two are tools Flotilla gives every agent, which it knows when to use:

| Way | Where it runs | Good for |
| --- | --- | --- |
| Subagents | Inside the agent, as Claude Code does on its own. | Splitting up the agent's own work. |
| Another agent | Another agent working in the same VM, on the same files. It can be a different model. | A review or second opinion from another model, or parallel work that doesn't need its own ports, database or branch. The agents started in one turn answer together, in one message. |
| A delegate | A new thread with a VM of its own, its own copy of the repo and its own branch. | Work that needs its own ports, database or checkout, or that runs long. Each one answers on its own. |

An agent in the same VM costs no extra VM. A delegate is a VM like any thread: a start, and its time.

Both work in their VM as any agent does, so if it stops under them mid-turn they get it back the same way: woken once, with a note that what was running in it is gone. A VM you stopped yourself, or in an archived thread, stays stopped for them too. See [Idle VMs](threads.md#idle-vms-stop-wake-and-keep-running).

## Ask for it

Say what you want in your prompt; the agent does the rest. For example:

- *Write the median function, then get reviews from Fable 5.1 and from Haiku 5.5, and sum up what they found.*
- *Delegate the database migration to an agent in its own VM, and tell me when it's pushed.*

Unless you name one, the other agent runs the same model as the first. The first agent then ends its turn with a line on what it handed off. When the answers arrive, they come into your thread as a new message, and the agent gets a new turn to tell you what they said.

An agent can also send a follow-up to an agent it started, or stop one. Ask for those in plain words too, such as *ask the reviewer to look at the tests as well*, or *stop the migration*.

## A thread of its own

An agent can also start a thread for you to follow yourself, as if you'd started it from **New thread**: its own row in the sidebar, its own VM and branch. It isn't a hand-off. It doesn't sit under the thread that started it, and it never reports back there; you read it, and write in it, as you would any thread. Ask for one in plain words:

- *Start a new thread to update the README, on Haiku 5.5.*
- *Start a separate thread in acme/api to bump its dependencies.*

Unless you say otherwise, it starts in the same project, on the same agent and model, with the same effort. You can name another project (or none, for a blank VM), another model or effort, a machine size, and a title. The agent tells you the new thread's title, and can read it later if you ask. Agents use this only when you ask for a separate thread: for work whose result they need, they delegate.

It's a VM like any thread you start. If boat won't start another VM, the thread shows why in its own row, with **Try again**, as one you started would.

## How it looks

Each agent the thread starts gets a card in the thread: its task's title, its agent and model, how many calls it made and how long it took. While it works, the card shows its latest call; open the card for **Asked to**, the task it was given, and its answer.

- A bar under the thread's header lists the agents still running. Click one to find its card.
- When answers arrive, a line such as *2 agents answered* shows above the agent's reply. Click it to see their cards.
- A delegate's card has **Open thread**. Its thread sits under the thread that started it in the sidebar, indented (the chevron at the foot of that thread's row folds them away, and the number beside its title says how many it handed off; archiving that thread archives them with it), its first prompt reads *From* and the title of that thread, and its header links back.
- Threads that agents started don't notify you; their answers go to the thread that asked.

![A thread where the agent handed a review to two other agents. Two cards at the top, Codex review of median.py on GPT-5.6 Terra and Haiku review of median.py on Claude Code with Haiku 5.5, each show their calls, time and the start of their answer. Below the agent's reply, a line reads 2 agents answered, followed by its summary of both reviews.](img/thread-day.webp)

Two reviewers in the same VM, and the summary after both answered.

The iPhone app shows the same cards, and opens a delegate's thread from its card.

## Limits

Hand-offs have limits, so an agent can't start a runaway chain of VMs. When a hand-off goes over one, it doesn't start, and the agent is told why.

| Limit | Value |
| --- | --- |
| How deep | 3 hand-offs down from a thread you started. Deeper than that, the agent does the work itself. |
| In one turn | 6 tasks handed off. |
| At once, per thread | 6 agents running in its VM, and 6 of its delegates with their VMs up. |
| At once, in all | 12 delegates with their VMs up under one thread you started, however deep. |
| Since your last message | 20 hand-offs, across the thread you started and every thread handed work from it. |

The last one stops agents from handing work back and forth all night. When it's reached, the thread says *Hand-off limit reached (20 since your last message). Send a message to continue.* Sending a message or a steer in the thread resets it.

A [thread of its own](#a-thread-of-its-own) isn't under the thread that started it, so the limits on depth and on VMs up don't apply to it. It still counts toward the 6 in one turn and the 20 since your last message, and so does anything it starts, until you write in it: then it's yours, with 20 of its own. So agents can't start threads that start threads without end. When a thread can't start because of a limit, the agent is told at once, and tells you.
