# commit the running merge without Cargo.lock
cd /home/lebron/ai-worktrees/rizzy-deck/integration
git add -A ':!Cargo.lock' && git diff --cached --name-only | grep -x Cargo.lock
git commit -q -m "$1

Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>" && git push -q origin next; git log --oneline -1; git status --short
