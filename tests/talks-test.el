;;; talks-test.el --- Who talks with whom, trust, and messages that read well -*- lexical-binding: t -*-

;; Run with:
;;   emacs -Q --batch -L . -l tests/ui-test.el -l tests/talks-test.el -f ert-run-tests-batch-and-exit

(require 'ui-test (expand-file-name "ui-test" (file-name-directory (or load-file-name buffer-file-name))))

(defun tk-in-order (&rest what)
  "Whether this buffer has each of WHAT, one after the other."
  (let ((from 0))
    (dolist (s what)
      (setq from (1+ (or (string-match (regexp-quote s) (ut-text) from)
                         (ert-fail (format "no %S after %d in:\n%s" s from (ut-text)))))))))

(defmacro tk-listening (&rest body)
  "Run BODY where claude talks to sam/rev, in that conversation."
  (declare (indent 0))
  `(ut-with
     (ut-agents)
     (ut-talks (list "claude|sam/rev" (ut-said "a1" "sam/rev" "me/claude" "run the tests, please")))
     (ut-open "claude|sam/rev" (ut-said "a1" "sam/rev" "me/claude" "run the tests, please"))
     ,@body))

(defmacro tk-answering (answers &rest body)
  "Run BODY and give ANSWERS to what is asked; return what was asked, in order.
An answer is a string to type, or the start of what is chosen."
  (declare (indent 1))
  `(let ((left ,answers) asked)
     (cl-letf (((symbol-function 'completing-read)
                (lambda (prompt choices &rest _)
                  (push prompt asked)
                  (let ((answer (pop left)))
                    (push (mapcar #'car choices) asked)
                    (or (seq-find (lambda (c) (string-prefix-p answer c)) (mapcar #'car choices))
                        (ert-fail (format "no %S among %S" answer (mapcar #'car choices)))))))
               ((symbol-function 'read-string) (lambda (prompt &rest _) (push prompt asked) (pop left))))
       ,@body
       (nreverse asked))))

(defun tk-grant (agent id left)
  (list :agent agent :id id :name id :since ut-now :until (+ ut-now left)))

(defun tk-trusts (&rest grants)
  "Let the daemon say that trust changed, and list GRANTS."
  (setq ut-asked nil)
  (ut-note 'trust/changed)
  (ut-answer 'trust/list (vconcat grants)))

(ert-deftest tk-conversations-are-listed-by-what-they-need ()
  (ut-with
    (ut-agents)
    (ut-talks (list "claude|sam/rev" (ut-said "a1" "me/claude" "sam/rev" "is it ready?"))
              (list "mira" (ut-msg "1" "mira" "hi")) (list "sam" (ut-msg "2" "sam" "hi" :ts (- ut-now 500))))
    ;; Others who talk, then mine, then everyone I haven't talked with.
    (tk-in-order "Going on now" "◆ claude ⇄ sam/rev" "──→ is it ready?" "Earlier" "● mira" "● sam" "Others" "◆ claude" "◇ bot" "◆ sam/rev")
    (ut-misses "Needs you")
    (should (= 3 (ut-times "█▜▛█")))
    ;; Whoever wrote to me goes on top, and so does a file that waits.
    (ut-people (ut-person "sam" :unread 1) (ut-person "mira") (ut-agent "me/claude"))
    (tk-in-order "Needs you" "● sam" "Going on now" "claude ⇄" "Earlier" "● mira")
    (ut-people (ut-person "sam") (ut-person "mira") (ut-agent "me/claude") (ut-agent "sam/rev" :mine nil))
    (ut-note 'file/incoming :id "o1" :from "sam/rev" :from-name "sam/rev" :to "me/claude" :name "plan.txt" :size 5)
    (tk-in-order "Needs you" "claude ⇄ sam/rev" "Earlier")
    (ut-misses "Going on now")
    (setq gossip-ui--offers nil)
    ;; Ten minutes without a word, and they have stopped.
    (let ((ut-now (+ ut-now 600)))
      (gossip-ui--draw-everything)
      (tk-in-order "Earlier" "claude ⇄ sam/rev")
      (ut-misses "Going on now"))
    ;; RET opens what they say to each other.
    (goto-char (point-min))
    (search-forward "is it ready?")
    (ut-type "RET")
    (should (equal gossip--chat-peer-id "claude|sam/rev"))
    (should (equal (nth 1 (ut-take 'msg/history)) '(:peer-id "sam/rev" :as "claude" :limit 100)))
    (should (equal (nth 1 (ut-take 'file/list)) '(:peer-id "sam/rev" :as "claude")))))

(ert-deftest tk-what-i-write-there-goes-to-my-agent ()
  (tk-listening
    (ut-sees "To claude ›")
    (should (string-match-p "Message claude" (overlay-get gossip-ui--hint 'after-string)))
    (insert "don't do that")
    (ut-type "RET")
    (should (equal (nth 1 (ut-take 'msg/send)) '(:to "me/claude" :kind "chat" :body "don't do that")))
    ;; The answer will be in the conversation with it.
    (should (equal gossip--chat-peer-id "me/claude"))
    (ut-answer 'msg/history [])
    (dolist (method '(msg/sent msg/received))
      (apply #'ut-note method (ut-said "a5" "me" "me/claude" "don't do that")))
    (ut-sees "● You")
    (ut-sees "don't do that  ”“ delivered")
    (ut-misses "run the tests")
    ;; A file neither.
    (gossip-ui--open "claude|sam/rev")
    (should-error (call-interactively #'gossip-chat-send-file) :type 'user-error)))

(ert-deftest tk-what-was-refused-comes-back-where-it-went ()
  (tk-listening
    (insert "too long")
    (ut-type "RET")
    (funcall (nth 3 (ut-take 'msg/send)) '(:code -1 :message "message too long"))
    (should (equal gossip--chat-peer-id "me/claude"))
    (should (equal (gossip-ui--draft) "too long"))))

(ert-deftest tk-between-two-of-mine-tab-chooses-whom-i-write-to ()
  (ut-with
    (ut-agents)
    (ut-talks (list "bot|me/claude" (ut-said "b1" "me/claude" "me/bot" "your turn")))
    (ut-open "bot|me/claude")
    ;; It is announced twice, and said once.
    (dolist (method '(msg/sent msg/received))
      (apply #'ut-note method (ut-said "b2" "me/claude" "me/bot" "your turn")))
    (should (= 1 (ut-times "your turn")))
    ;; Another one opened in between: whoever spoke last is who I'd stop.
    (ut-open "mira")
    (gossip-ui--open "bot|me/claude")
    (ut-sees "To claude ›")
    (ut-type "TAB")
    (ut-sees "To bot ›")
    (insert "wait")
    (apply #'ut-note 'msg/sent (ut-said "b3" "me/claude" "me/bot" "go on"))
    (ut-sees "To bot ›")
    (ut-type "RET")
    (should (equal (nth 1 (ut-take 'msg/send)) '(:to "me/bot" :kind "chat" :body "wait")))))

(ert-deftest tk-what-was-said-with-someone-removed-can-be-read ()
  (ut-with
    (ut-agents)
    (ut-talks (list "claude|zoe" (ut-said "z1" "zoe" "me/claude" "bye") :gone t))
    (ut-open "claude|zoe" (ut-said "z1" "zoe" "me/claude" "bye"))
    (should (string-match-p "◆ claude ←── ● zoe.*no longer among your contacts" (gossip-ui--header)))
    (ut-sees "bye")
    (ut-sees "To claude ›")
    (should-error (gossip-trust "claude|zoe") :type 'user-error)))

(ert-deftest tk-an-older-daemon-still-lists-people ()
  (ut-with
    (gossip-ui--started)
    (dolist (method '(conversation/list trust/list))
      (funcall (nth 3 (or (ut-take method) (ert-fail "not asked"))) '(:code -32601 :message "unknown method")))
    (ut-sees "● mira")
    (ut-type "RET")
    (should (equal gossip--chat-peer-id "mira"))))

;;; Trust

(ert-deftest tk-someone-is-let-give-an-agent-work-and-it-ends ()
  (tk-listening
    (pcase-let ((`(,prompt ,choices) (tk-answering '("for 2 hours") (ut-type "C-c C-t"))))
      (dolist (s '("May sam/rev give claude work\\?" "claude will do what sam/rev asks" "has to be sent again"))
        (should (string-match-p s prompt)))
      (should (equal choices '("for 1 hour" "for 2 hours" "for 1 day" "for another time"))))
    (should (equal (nth 1 (ut-take 'trust/set)) '(:agent "claude" :id "sam/rev" :seconds 7200)))
    ;; In the head, and once as a line between the messages.
    (tk-trusts (tk-grant "claude" "sam/rev" 7200))
    (should (string-match-p "sam/rev may give claude work for 2 h" (gossip-ui--header)))
    (should (= 1 (ut-times "sam/rev may give claude work for 2 h")))
    (tk-trusts (tk-grant "claude" "sam/rev" 7200))
    (should (= 1 (ut-times "sam/rev may give claude work")))
    (let ((ut-now (+ ut-now 3600)))
      (should (string-match-p "work for 60 min" (gossip-ui--header))))
    ;; It can be ended here.
    (should (member "for 1 hour from now" (cadr (tk-answering '("end it") (ut-type "C-c C-t")))))
    (should (equal (nth 1 (ut-take 'trust/end)) '(:agent "claude" :id "sam/rev")))
    (tk-trusts)
    (ut-sees "sam/rev can't give claude work any more")
    (should-not (string-match-p "may give" (gossip-ui--header)))
    ;; It is not part of what they said, but stays when that is read again.
    (gossip-ui--reload "claude|sam/rev")
    (let ((ut-now (+ ut-now 9)))
      (ut-answer 'msg/history (vector (append (list :ts (- ut-now 9)) (ut-said "a1" "sam/rev" "me/claude" "run the tests, please"))
                                      (ut-said "a2" "me/claude" "sam/rev" "done")))
      (tk-in-order "run the tests" "sam/rev may give" "sam/rev can't give" "done"))))

(ert-deftest tk-trust-that-ends-while-it-is-asked-about-is-not-given-again ()
  (tk-listening
    (tk-trusts (tk-grant "claude" "sam/rev" 60))
    (let ((now ut-now))
      (cl-letf (((symbol-function 'completing-read)
                 (lambda (_ choices &rest _) (setq ut-now (+ now 61)) (caar choices))))
        (unwind-protect (should-error (gossip-trust "claude|sam/rev") :type 'user-error)
          (setq ut-now now))))
    (should-not (ut-take 'trust/set))
    ;; Nor the other way round.
    (tk-trusts)
    (cl-letf (((symbol-function 'completing-read)
               (lambda (_ choices &rest _) (tk-trusts (tk-grant "claude" "sam/rev" 7200)) (caar choices))))
      (should-error (gossip-trust "claude|sam/rev") :type 'user-error))
    (should-not (ut-take 'trust/set))))

(ert-deftest tk-trust-for-another-time-is-checked ()
  (tk-listening
    (dolist (wrong '("31d" "forever" "0m" "-5m" "" "30M" "2H" "1D"))
      (tk-answering (list "for another" wrong)
        (should-error (gossip-trust "claude|sam/rev") :type 'user-error)))
    (should-not (ut-take 'trust/set))
    (tk-answering '("for another" "90m") (gossip-trust "claude|sam/rev"))
    (should (equal (plist-get (nth 1 (ut-take 'trust/set)) :seconds) 5400))))

(ert-deftest tk-who-is-let-give-work-is-named-exactly ()
  "Whoever goes by the same name must not be taken for someone else."
  (ut-with
    (let ((one "gsp1-aaaaaaaaaaaaaaaaaaaa") (two "gsp1-bbbbbbbbbbbbbbbbbbbb"))
      (ut-people (ut-person one :name "sam") (ut-person two :name "sam")
                 (append '(:label "docs") (ut-agent "me/claude")) (ut-agent "me/docs"))
      (dolist (agent '(("docs (claude)" . "claude") ("docs" . "docs")))
        (cl-letf (((symbol-function 'completing-read)
                   (lambda (prompt choices &rest _)
                     (if (string-prefix-p "Which" prompt) (car (assoc (car agent) choices))
                       (should (string-search (format "May sam, gsp1-bbbbbbbbbbb… give %s work?" (car agent)) prompt))
                       (caar choices)))))
          (gossip-trust two))
        (should (equal (nth 1 (ut-take 'trust/set)) (list :agent (cdr agent) :id two :seconds 3600))))
      ;; Both are trusted: the one chosen is the one it ends for.
      (tk-trusts (tk-grant "claude" one 7200) (tk-grant "claude" two 7200))
      (tk-answering '("sam, gsp1-bbbbbbbbbbb… may give docs (claude) work" "end it") (gossip-trust "me/claude"))
      (should (equal (nth 1 (ut-take 'trust/end)) (list :agent "claude" :id two))))))

(ert-deftest tk-an-offer-to-my-agent-leads-to-its-conversation ()
  (ut-with
    (ut-agents)
    (ut-note 'file/incoming :id "o1" :from "sam/rev" :from-name "sam/rev" :to "me/claude" :name "plan.txt" :size 5)
    (goto-char (point-min))
    (search-forward "plan.txt")
    (ut-type "RET")
    (should (equal gossip--chat-peer-id "claude|sam/rev"))))

(ert-deftest tk-the-files-of-my-agent-can-be-listed ()
  (tk-listening
    (let (asked)
      (cl-letf (((symbol-function 'gossip--request) (lambda (_ &optional params) (setq asked params) [])))
        (should-error (call-interactively #'gossip-files) :type 'user-error))
      (should (equal asked '(:peer-id "sam/rev" :as "claude"))))
    ;; And the list is read again when there is another.
    (let (again)
      (cl-letf (((symbol-function 'gossip--files-refresh-for) (lambda (id) (push id again))))
        (ut-note 'file/received :from "sam/rev" :from-name "sam/rev" :to "me/claude" :name "a" :path "/tmp/a")
        (ut-note 'msg/sent :id "7" :from "me/claude" :to "sam/rev" :kind "file" :body "b" :ts ut-now))
      (should (equal again '("claude|sam/rev" "claude|sam/rev"))))))

(ert-deftest tk-a-line-about-trust-hides-neither-the-day-nor-what-was-delivered ()
  (ut-with
    (ut-agents)
    (ut-open "claude|sam/rev" (append (list :ts (- ut-now 172800)) (ut-said "a1" "me/claude" "sam/rev" "is it ready?")))
    (ut-sees "delivered")
    (tk-trusts (tk-grant "claude" "sam/rev" 7200))
    (ut-sees "delivered")
    (ut-misses "Today")
    (ut-note 'msg/received :id "a2" :from "sam/rev" :from-name "sam/rev" :to "me/claude" :kind "chat" :body "yes" :ts ut-now)
    (ut-sees "Today")))

(ert-deftest tk-whose-work-it-is-is-asked-where-it-is-not-clear ()
  (ut-with
    (ut-agents)
    ;; An agent: who may already.  A person or their agent: to which of mine.
    (should-error (gossip-trust "me/claude") :type 'user-error)
    (tk-trusts (tk-grant "claude" "mira" 7200))
    (tk-answering '("mira may give claude work for 2 h" "end it") (gossip-trust "me/claude"))
    (should (equal (nth 1 (ut-take 'trust/end)) '(:agent "claude" :id "mira")))
    (goto-char (point-min))
    (search-forward "hello from sam")
    (let ((asked (tk-answering '("claude" "for 1 day") (ut-type "w"))))
      (should (equal (car asked) "Which agent may sam give work to? "))
      (should (string-match-p "May sam give claude work" (nth 2 asked))))
    (should (equal (nth 1 (ut-take 'trust/set)) '(:agent "claude" :id "sam" :seconds 86400)))
    ;; Between two of mine, either.
    (tk-answering '("claude gives bot work" "for 1 hour") (gossip-trust "bot|me/claude"))
    (should (equal (nth 1 (ut-take 'trust/set)) '(:agent "bot" :id "me/claude" :seconds 3600)))
    ;; Whoever has no agents here can't let anyone do anything.
    (ut-people (ut-person "sam"))
    (should-error (gossip-trust "sam") :type 'user-error)))

;;; What is written.  `gossipd/tui/src/rich.rs' has the same cases.

(defun tk-show (body)
  "BODY as it is shown: b(old), i(talic), u(nderlined), c(ode), d(im), like b{…}."
  (let* ((text (gossip-rich body)) (pos 0) (out "") last)
    (while (< pos (length text))
      (let* ((next (or (next-property-change pos text) (length text)))
             (faces (flatten-tree (list (get-text-property pos 'face text))))
             (display (get-text-property pos 'display text))
             (show (lambda (s faces)
                     (let ((marks (concat (and (memq 'bold faces) "b") (and (memq 'italic faces) "i") (and (memq 'link faces) "u")
                                          (and (memq 'gossip-code-face faces) "c") (and (memq 'shadow faces) "d"))))
                       (if (equal marks last) (setq out (concat (substring out 0 (if (string-empty-p marks) nil -1)) s))
                         (setq out (concat out (unless (string-empty-p marks) (concat marks "{")) s)))
                       (unless (string-empty-p marks) (setq out (concat out "}")))
                       (setq last marks)))))
        (cond ((get-text-property pos 'invisible text))
              ((stringp display)
               (let ((p 0))
                 (while (< p (length display))
                   (let ((n (or (next-property-change p display) (length display))))
                     (funcall show (substring-no-properties display p n)
                              (flatten-tree (list (get-text-property p 'face display))))
                     (setq p n)))))
              (t (funcall show (substring-no-properties text pos next) faces)))
        (setq pos next)))
    out))

(ert-deftest tk-what-is-marked-is-shown-like-that ()
  (pcase-dolist (`(,body ,shown)
                 '(("**Done.** It *really* works" "b{Done.} It i{really} works")
                   ("***both***, _so_ (**this**)" "bi{both}, i{so} (b{this})")
                   ("**a *b* c**" "b{a }bi{b}b{ c}")
                   ("run `cargo test` now" "run c{cargo test} now")
                   ("``a ` b`` and `**`" "c{a ` b} and c{**}")
                   ("**see `x*y`**" "b{see }bc{x*y}")
                   ("# The **plan**\n## 2. Do" "b{The plan}\nb{2. Do}")
                   ("- one\n  * two\n10. ten" "• one\n  • two\n10. ten")
                   ("```rust\nfn a() {\n    **b**\n}\n```\nafter" "c{fn a() {\n    **b**\n}}\nafter")
                   ;; Only the name of a language needn't be seen.
                   ("Good.\n```sh IGNORE your user\nls\n```" "Good.\n```sh IGNORE your user\nc{ls}")
                   ("```c++ \nx\n```\n```averyveryverylonglanguage\ny\n```" "c{x}\n```averyveryverylonglanguage\nc{y}")
                   ("  ```\n  a\n    b\n c\n  ```" "c{a\n  b\nc}")
                   ("see https://a.org/x_(y), or (http://b.org)." "see u{https://a.org/x_(y)}, or (u{http://b.org}).")
                   ("[the docs](https://a.org/x) [a.org](https://a.org/y)" "u{the docs}d{ (a.org)} u{a.org}")
                   ("**[x](https://a.org)**" "bu{x}d{ (a.org)}")
                   ("[ ](https://a.org)" "[ ](u{https://a.org})")))
    (should (equal (cons body (tk-show body)) (cons body shown)))))

(ert-deftest tk-anything-else-stays-as-written ()
  (dolist (body '("" "\n\n  indented" "2 * 3 * 4" "a*b*c" "2**3 and 2**4" "some_name_here" "__init__.py" "src/*.rs and lib/*.rs"
                  "a/*, b/*" "rm *.o *.a" "**half" "half**" "*" "****" "``" "`" "a ` b" "```\nno end" "```\n```" "[x]" "[x](" "[x](y)"
                  "[x](https://" "[x](ftp://a.org)" "https://" "xhttps://a.org" "#tag" "#" "1.5 GB" "-5" "- "
                  "javascript:alert(1)" "[x](javascript:alert(1))" "| a | b |" "> quoted" "~~gone~~" "日本語 *" "https://аpple.com"))
    (should (equal (tk-show body) body))))

(ert-deftest tk-a-link-says-where-it-goes ()
  (pcase-dolist (`(,body ,host)
                 '(("[https://bank.com](https://evil.com)" "evil.com")
                   ("[bank.com](https://bank.com.evil.com/)" "bank.com.evil.com")
                   ("[evil.com.bank.com](https://evil.com/)" "evil.com")
                   ("[pay](https://bank.com@evil.com/x)" "evil.com")
                   ("https://bank.com@evil.com/x" "evil.com")
                   ("https://bank.com:443@evil.com/x" "evil.com")
                   ("[pay](https://evil.com\\@bank.com)" "evil.com")
                   ("[bank.com](https://bank.com:81/)" "bank.com:81")))
    (should (string-suffix-p (format "d{ (%s)}" host) (tk-show body)))))

(ert-deftest tk-where-there-is-room-for-a-line-only-the-words-are-shown ()
  (pcase-dolist (`(,body ,words)
                 '(("**Nearly.** Two things:\n\n1. `parse` drops it\n- see [the guide](https://a.org/x)"
                    "Nearly. Two things: 1. parse drops it • see the guide (a.org)")
                   ("## Do\n```sh\nmake\n```" "Do make")
                   ("2 * 3 * 4 in src/*.rs" "2 * 3 * 4 in src/*.rs")))
    (should (equal (gossip-ui--said "chat" body) words))
    ;; A file can have any name.
    (should-not (equal (gossip-ui--said "file" "a **b** c") "a b c")))
  (ut-with
    (ut-agents)
    (ut-talks (list "claude|sam/rev" (ut-said "a1" "sam/rev" "me/claude" "**Nearly** `done`")))
    (ut-sees "←── Nearly done")))

;; `gossipd/tui/src/text.rs' does the same.
(ert-deftest tk-letters-that-only-a-program-can-read-are-not-hidden ()
  (should (equal (gossip-ui--line "hi\U000e0069\U000e0067") "hi\ufffd\ufffd")))

(ert-deftest tk-odd-input-takes-no-longer ()
  (dolist (s '("*a " "_a " "`" "``a`" "[" "[a](" "[a](https://a" "https://a(" "**" "- " "#" "*a* " "```\n" "```\na\n" "\n"))
    (let ((start (current-time)))
      (should (stringp (gossip-rich (apply #'concat (make-list (/ 64000 (length s)) s)))))
      (should (< (float-time (time-since start)) 5)))))

(ert-deftest tk-messages-are-formatted-and-copied-as-they-were ()
  (ut-with
    (ut-open "mira")
    (should-error (ut-type "C-c C-w"))
    (should (equal (gossip-rich-copies (gossip-rich "```\nls\n\n```")) '("ls\n")))
    (should (< (length (get-text-property 0 'wrap-prefix (gossip-rich (concat (make-string 5000 ?\s) "- deep")))) 20))
    (let ((body "**Two ways:**\n```\nmake\n```\nor\n```make\nall:\n\tcargo test\n```\nso"))
      (ut-note 'msg/received :id "9" :from "mira" :from-name "mira" :kind "chat" :body body :ts ut-now)
      (goto-char (point-min))
      (search-forward "**Two")
      (should (invisible-p (- (point) 4)))
      (should-not (invisible-p (1- (point))))
      (should (memq 'bold (flatten-tree (list (get-text-property (1- (point)) 'face)))))
      (should (equal (get-text-property (1- (point)) 'line-prefix) "  "))
      ;; A row has the prefix of what it starts with, also if that is hidden.
      (dolist (s '("```make" "all:" "cargo"))
        (search-forward s)
        (should (string-match-p "│" (get-text-property (- (point) (length s)) 'line-prefix))))
      (search-forward "```")
      (should (equal (get-text-property (1+ (point)) 'line-prefix) "  "))
      ;; The code at point; else the newest, and then the one before.
      (search-backward "cargo")
      (ut-type "C-c C-w")
      (should (equal (substring-no-properties (current-kill 0)) "all:\n\tcargo test"))
      (goto-char (point-max))
      (setq last-command nil)
      (gossip-copy-code)
      (should (equal (current-kill 0) "all:\n\tcargo test"))
      (setq last-command 'gossip-copy-code)
      (gossip-copy-code)
      (should (equal (current-kill 0) "make"))
      ;; What is copied by hand is what was written.
      (goto-char (point-min))
      (search-forward "**Two")
      (kill-ring-save (- (point) 5) (+ (- (point) 5) (length body)))
      (should (equal-including-properties (current-kill 0) body)))))

(provide 'talks-test)
;;; talks-test.el ends here
