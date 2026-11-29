### Fixed
- **The assistant no longer leaves a demo phrase looping:** a demo an agent
  starts (assistant or an attached MCP agent) now stops by itself after two
  passes of the phrase (8 to 20 s), never in the middle of a listen that is
  still judging it. The assistant is also told to play a demo only when you
  asked to hear something, to say that it is playing, and to stop it once it
  is done. Demos you start yourself still loop until you stop them.
