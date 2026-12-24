# Cldux

An unofficial Linux client for cmux: workspaces of terminals, browser pages and coding agents. Called cmux-linux until the rename.

## Language

**Layout**:
The arrangement of a user's workspaces, splits and tabs, including which folder or page each tab holds. It does not include terminal history or running programs.
_Avoid_: Session, state

**Chat**:
One conversation with a coding agent, kept on disk by the agent itself. The **App** holds only the link between a **Chat** and the pane it was in.
_Avoid_: Session, transcript, conversation

**Quit**:
The user's request to close the **App** and end every program in it. A crash, a reboot or closing one window is not a **Quit**.
_Avoid_: Close, exit

**App**:
The program the user sees and works in: windows, sidebar, browser and math view. It is written by this project.
_Avoid_: Client, frontend, cmux, cmux-linux

**Server**:
The background program that runs the user's terminals and remembers the **Layout**. It is written by Manaflow and shipped with the **App** unchanged.
_Avoid_: Daemon, backend, cmux-tui (in prose)

**Agent Inbox**:
The list of **Chats** that have finished or are waiting for the user, where the user can read the last message and reply without going to the **Chat**.
_Avoid_: Notifications, alerts, feed

**Last Prompt**:
The message the user most recently sent to a coding agent, in any workspace. Jumping to it means going to that **Chat**.
_Avoid_: Shell prompt, previous prompt

**Dock**:
A shell beside the workspaces, one per window, that stays in view when the user switches workspace.
_Avoid_: Sidebar terminal, panel

**Chief**:
The one agent that hands the user's tasks to other agents, giving each task its own workspace.
_Avoid_: Orchestrator, manager, assistant
