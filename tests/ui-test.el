;;; ui-test.el --- the Emacs screens against a stand-in daemon  -*- lexical-binding: t -*-
;; emacs -Q --batch -L . -l tests/ui-test.el -f ert-run-tests-batch-and-exit
;; Notices go in, and what the buffers show and ask for comes out.

(require 'ert)
(require 'gossip)
(require 'gossip-doc)

(defvar ut-asked nil "Requests nobody answered yet, oldest first: (METHOD PARAMS THEN ELSE).")
(defvar ut-live t)
(defconst ut-now 1798000000.0)

(cl-defun ut-async (_conn method params &key success-fn error-fn &allow-other-keys)
  (setq ut-asked (append ut-asked (list (list method params success-fn error-fn)))))

(defun ut-take (method)
  "The oldest unanswered request for METHOD, or nil."
  (when-let* ((r (assq method ut-asked)))
    (setq ut-asked (delq r ut-asked))
    r))

(defun ut-answer (method value)
  (funcall (nth 2 (or (ut-take method) (error "%s was not asked: %S" method (mapcar #'car ut-asked))))
           value))

(defun ut-note (method &rest params)
  (gossip--dispatch-notification nil method params)
  ;; What it changes is drawn a moment later.
  (when (bound-and-true-p gossip-status--timer) (gossip-status--draw)))

(defun ut-people (&rest people)
  "Let the daemon list PEOPLE, whatever made us ask."
  (when gossip-ui--refresh-timer
    (cancel-timer gossip-ui--refresh-timer)
    (setq gossip-ui--refresh-timer nil))
  (setq ut-asked (seq-remove (lambda (r) (eq (car r) 'contact/list)) ut-asked))
  (gossip-ui--set-people (vconcat people)))

(cl-defun ut-person (id &key (online t) (unread 0) (name id) (undelivered 0) (ts ut-now) (body (concat "hello from " id)))
  (list :id id :name name :online (if online t :json-false) :path (and online "direct") :unread unread
        :undelivered undelivered :turned-away :json-false :files "default"
        :last (list :body body :kind "chat" :ts ts :mine :json-false)))

(cl-defun ut-msg (id from body &key (delivered t) (kind "chat") failed (ts ut-now))
  (append (list :id id :from from :kind kind :body body :ts ts :failed failed
                :delivered (if delivered t :json-false))
          (and (equal from "me") '(:to "mira" :to-name "mira"))))

(defmacro ut-with (&rest body)
  "Run BODY with mira (online) and sam (away) as contacts, on the page with everything."
  (declare (indent 0))
  `(let ((ut-asked nil) (ut-live t) (gossip--connection 'fake) (gossip--node-id "me")
         (gossip-ui--offers nil) (gossip-ui--people nil) (gossip-ui--listed nil) (gossip-ui--menu nil)
         (gossip-talks--all nil) (gossip-talks--trust nil) (gossip-doc--docs nil) (gossip-sessions--all nil)
         (gossip--chat-buffers (make-hash-table :test #'equal)))
     (cl-letf (((symbol-function 'jsonrpc-async-request) #'ut-async)
               ((symbol-function 'jsonrpc-request) (lambda (_c method &rest _) (error "Blocking request: %s" method)))
               ((symbol-function 'gossip--live-p) (lambda () ut-live))
               ((symbol-function 'gossip-ensure) (lambda () 'fake))
               ((symbol-function 'float-time) (lambda (&optional time) (if time (time-convert time 'integer) ut-now)))
               ((symbol-function 'frame-focus-state) (lambda (&rest _) t))
               ;; What is chosen is in `gossip-ui--menu'; the menu itself waits for keys.
               ((symbol-function 'transient-setup) #'ignore))
       (unwind-protect
           (save-window-excursion
             (delete-other-windows)
             (gossip-status--forget)
             (gossip)
             (ut-people (ut-person "mira") (ut-person "sam" :online nil :ts (- ut-now 500)))
             ,@body)
         (mapc (lambda (b) (when (string-match-p "\\`\\*gossip" (buffer-name b))
                             (let ((kill-buffer-query-functions nil)) (kill-buffer b))))
               (buffer-list))))))

(defun ut-text (&optional buffer)
  (with-current-buffer (or buffer (current-buffer))
    (buffer-substring-no-properties (point-min) (point-max))))

(defun ut-sees (what &optional buffer)
  (or (string-match-p (regexp-quote what) (ut-text buffer))
      (ert-fail (format "no %S in:\n%s" what (ut-text buffer)))))

(defun ut-misses (what &optional buffer)
  (or (not (string-match-p (regexp-quote what) (ut-text buffer)))
      (ert-fail (format "%S in:\n%s" what (ut-text buffer)))))

(defun ut-open (id &rest messages)
  "Go to the chat with ID, whose history is MESSAGES."
  (gossip-ui--open id)
  (ut-answer 'msg/history (vconcat messages)))

(defun ut-type (keys) (execute-kbd-macro (kbd keys)))

(defun ut-offer (id from)
  (ut-note 'file/incoming :id id :from from :from-name from :name "photos.zip" :size 48000000))

(ert-deftest ut-the-mode-line-says-how-much-is-new ()
  (ut-with
    (should (equal (gossip-ui--mode-line) ""))
    (ut-people (ut-person "mira" :unread 2) (ut-person "sam" :online nil))
    (ut-offer "o1" "sam")
    (should (equal (substring-no-properties (gossip-ui--mode-line)) " gossip 3"))
    (let ((gossip-mode-line-unread nil)) (should (equal (gossip-ui--mode-line) "")))))

(ert-deftest ut-a-message-goes-out-and-shows-how-far-it-got ()
  (ut-with
    (ut-open "mira" (ut-msg "1" "mira" "are you there?") (ut-msg "2" "me" "yes"))
    (ut-sees "are you there?")
    (ut-sees "yes  delivered")
    (insert "on my way")
    (ut-type "RET")
    (should (equal (nth 1 (ut-take 'msg/send)) '(:to "mira" :kind "chat" :body "on my way")))
    (ut-misses "on my way")
    (dotimes (_ 2)
      (ut-note 'msg/sent :id "3" :to "mira" :to-name "mira" :kind "chat" :body "on my way" :ts ut-now))
    (ut-sees "on my way  sending")
    (should (= 2 (length (split-string (ut-text) "on my way"))))
    (ut-note 'msg/delivered :to "mira" :msg-id "3")
    (ut-sees "on my way  delivered")
    ;; Nothing typed, nothing sent.
    (ut-type "RET")
    (should-not (ut-take 'msg/send))))

(ert-deftest ut-a-refused-message-comes-back ()
  (ut-with
    (ut-open "mira")
    (insert "too long")
    (ut-type "RET")
    (funcall (nth 3 (ut-take 'msg/send)) '(:code -1 :message "message too long"))
    (should (equal (gossip-ui--draft) "too long"))))

(ert-deftest ut-writing-is-not-disturbed-by-what-arrives ()
  (ut-with
    (ut-open "mira" (ut-msg "1" "mira" "hi"))
    (insert "half a thought")
    (backward-char 8)
    (ut-note 'msg/received :id "9" :from "mira" :from-name "mira" :kind "chat" :body "wait" :ts ut-now)
    (ut-sees "wait")
    (insert "|")
    (should (equal (gossip-ui--draft) "half a| thought"))
    ;; What was said can't be edited, and the line can hold several.
    (goto-char (point-min))
    (should-error (insert "x") :type 'text-read-only)
    (goto-char (point-max))
    (ut-type "C-j")
    (insert "two")
    (should (equal (gossip-ui--draft) "half a| thought\ntwo"))
    (goto-char (point-max))
    (ut-type "C-a")
    (should (equal (buffer-substring (point) (point-max)) "two"))))

(ert-deftest ut-typing-while-a-file-waits-never-answers-it ()
  (ut-with
    (ut-open "mira")
    (ut-offer "o1" "mira")
    (ut-sees "photos.zip")
    (ut-type "y e s SPC a d o")
    (should (equal (gossip-ui--draft) "yes ado"))
    (should-not (ut-take 'file/respond))
    (ut-type "C-c C-a")
    (should (equal (nth 1 (ut-take 'file/respond)) '(:id "o1" :accept t)))
    (ut-note 'file/answered :id "o1" :accepted t)
    (ut-misses "Decline")))

(ert-deftest ut-an-offer-can-be-answered-with-its-buttons ()
  (ut-with
    (ut-offer "o1" "sam")
    (ut-open "sam")
    (ut-sees "photos.zip  48.0 MB")
    (goto-char (point-min))
    (search-forward "Decline")
    (backward-char 2)
    (ut-type "RET")
    (should (equal (nth 1 (ut-take 'file/respond)) '(:id "o1" :accept :json-false)))
    (goto-char (point-min))
    (search-forward "Save elsewhere")
    (backward-char 2)
    (cl-letf (((symbol-function 'read-directory-name) (lambda (&rest _) "/tmp/in/")))
      (ut-type "RET"))
    (should (equal (nth 1 (ut-take 'file/respond)) '(:id "o1" :accept t :dir "/tmp/in/")))))

(ert-deftest ut-a-file-is-not-there-before-its-bytes-are ()
  (ut-with
    ;; Only the newest says it in words.
    (ut-open "mira" (ut-msg "f1" "me" "build.tar" :kind "file" :delivered nil))
    (ut-note 'msg/delivered :to "mira" :msg-id "f1")
    (ut-sees "sending")
    (ut-misses "delivered")))

(ert-deftest ut-only-what-is-in-front-of-you-counts-as-read ()
  (ut-with
    (ut-open "mira" (ut-msg "1" "mira" "old"))
    (gossip)
    (setq ut-asked nil)
    (ut-note 'msg/received :id "9" :from "mira" :from-name "mira" :kind "chat" :body "psst" :ts ut-now)
    (ut-people (ut-person "mira" :unread 1))
    (should-not (ut-take 'msg/markRead))
    (gossip-ui--open "mira")
    (gossip-ui--settle)
    (should (equal (nth 1 (ut-take 'msg/markRead)) '(:peer-id "mira")))
    (should (< (string-match "old" (ut-text)) (string-match "New" (ut-text)) (string-match "psst" (ut-text))))
    ;; One that arrives while you look is simply there.
    (ut-note 'msg/received :id "10" :from "mira" :from-name "mira" :kind "chat" :body "again" :ts ut-now)
    (ut-people (ut-person "mira" :unread 1))
    (should (ut-take 'msg/markRead))
    (should (< (string-match "New" (ut-text)) (string-match "psst" (ut-text))))))

(ert-deftest ut-tab-goes-to-what-is-new ()
  (ut-with
    (ut-open "mira")
    (ut-people (ut-person "mira") (ut-person "sam" :unread 1))
    (should (string-match-p "sam wrote to you" (gossip-ui--header)))
    (ut-type "TAB")
    (should (equal gossip--chat-peer-id "sam"))
    (ut-offer "o1" "mira")
    (ut-people (ut-person "mira") (ut-person "sam"))
    (ut-type "TAB")
    (should (equal gossip--chat-peer-id "mira"))))

(ert-deftest ut-a-file-that-did-not-arrive-never-looks-delivered ()
  (ut-with
    (ut-open "mira" (ut-msg "7" "me" "build.tar" :kind "file" :delivered nil :failed "mira declined it"))
    (ut-sees "build.tar  mira declined it")
    (ut-misses "delivered")
    (setq ut-asked nil)
    (ut-note 'transfer/failed :transfer-id "t" :to "mira" :name "build.tar" :error "gone")
    (should (ut-take 'msg/history))
    ;; Nor does one that did: that is read again too, once it is there.
    (ut-note 'transfer/update :id "t" :to "mira" :state "sending" :sent 1 :size 2)
    (should-not (ut-take 'msg/history))
    (ut-note 'transfer/update :id "t" :to "mira" :state "done" :sent 2 :size 2)
    (should (ut-take 'msg/history))))

(ert-deftest ut-what-contacts-choose-cannot-draw-the-screen ()
  (ut-with
    (let ((evil "bob\n● admin\e[2J%b\u202e\u061c"))
      (ut-people (ut-person "x" :name evil :body evil))
      (should-not (string-match-p "^ *● admin" (ut-text)))
      (should-not (string-match-p "[\e\u202e\u061c]" (ut-text)))
      (ut-open "x" (ut-msg "1" "x" evil))
      (ut-answer 'file/list (vector (list :id "1" :direction "received" :path (concat "/tmp/" evil))))
      (ut-sees "saved: ")
      (should-not (string-match-p "[\e\u202e\u061c]" (ut-text)))
      (should-not (string-match-p "\n" (buffer-name)))
      (should (string-match-p "%%b" (gossip-ui--header))))))

(ert-deftest ut-a-date-no-clock-can-show-breaks-nothing ()
  (ut-with
    (dolist (ts '(1e300 -1e300 0 nil))
      (ut-people (ut-person "mira" :ts ts) (ut-person "sam" :online nil :ts ts))
      (ut-sees "sam"))
    (ut-open "mira" (ut-msg "1" "mira" "first" :ts 1e300) (ut-msg "2" "mira" "second" :ts -1e300))
    (ut-sees "second")
    (gossip-ui--header)
    (should (equal (gossip-ui--draft) ""))))

(ert-deftest ut-a-drawing-that-fails-changes-nothing ()
  (ut-with
    (ut-open "mira" (ut-msg "1" "mira" "my secret plans"))
    (insert "ok")
    (cl-letf (((symbol-function 'gossip-ui--draw-message) (lambda (&rest _) (insert "half") (error "Oops"))))
      (ut-note 'msg/received :id "9" :from "mira" :from-name "mira" :kind "chat" :body "wait" :ts ut-now))
    (ut-sees "my secret plans")
    (ut-misses "half")
    (should (equal (gossip-ui--draft) "ok"))))

(ert-deftest ut-a-message-that-arrives-while-the-history-loads-is-kept ()
  (ut-with
    (gossip-ui--open "mira")
    (ut-note 'msg/received :id "3" :from "mira" :from-name "mira" :kind "chat" :body "just now" :ts ut-now)
    (ut-answer 'msg/history (vector (ut-msg "1" "mira" "before")))
    (ut-sees "just now")
    ;; Loaded again, as after each file: with this one, or without the next.
    (ut-note 'transfer/failed :to "mira" :name "f" :error "x")
    (ut-note 'msg/received :id "4" :from "mira" :from-name "mira" :kind "chat" :body "and this" :ts ut-now)
    (ut-answer 'msg/history (vector (ut-msg "1" "mira" "before") (ut-msg "3" "mira" "just now")))
    (should (equal (mapcar (lambda (m) (plist-get m :id)) gossip-ui--messages) '("1" "3" "4")))
    (gossip-chat-refresh)
    (ut-note 'msg/sent :id "1" :to "mira" :kind "chat" :body "yes" :ts ut-now)
    (ut-note 'msg/delivered :to "mira" :msg-id "1")
    (ut-answer 'msg/history (vector (ut-msg "1" "mira" "before")))
    (ut-sees "yes  delivered")))

(ert-deftest ut-messages-that-were-not-taken-come-back-in-front-of-the-next ()
  (ut-with
    (ut-open "mira")
    (dolist (text '("first" "second"))
      (insert text)
      (ut-type "RET"))
    (insert "third")
    (dotimes (_ 2) (funcall (nth 3 (ut-take 'msg/send)) '(:code -1 :message "Server died")))
    (should (equal (gossip-ui--draft) "first\nsecond\nthird"))
    (insert "!")
    (should (equal (gossip-ui--draft) "first\nsecond\nthird!"))
    (ut-type "RET")
    (insert "first of all")
    (funcall (nth 3 (ut-take 'msg/send)) '(:code -1 :message "Server died"))
    (should (equal (gossip-ui--draft) "first\nsecond\nthird!\nfirst of all"))))

(ert-deftest ut-selection-and-undo-survive-news ()
  (ut-with
    (ut-open "mira" (ut-msg "1" "mira" "copy this please"))
    (insert "draft")
    (let ((marked (lambda () (buffer-substring-no-properties (region-beginning) (region-end)))))
      (goto-char (point-min))
      (search-forward "copy ")
      (push-mark (point) t t)
      (search-forward "please")
      (should (equal (funcall marked) "this please"))
      ;; Someone comes online: nothing to draw in here.
      (ut-people (ut-person "mira") (ut-person "sam"))
      (should (equal (funcall marked) "this please"))
      (should buffer-undo-list)
      (ut-note 'msg/received :id "9" :from "mira" :from-name "mira" :kind "chat" :body "wait" :ts ut-now)
      (ut-sees "wait")
      (should (equal (funcall marked) "this please"))
      (should mark-active))))

(ert-deftest ut-a-daemon-that-does-not-say-is-not-doubted ()
  (ut-with
    (ut-open "mira" (list :id "1" :from "me" :kind "chat" :body "years ago" :ts ut-now))
    (ut-sees "delivered")))

(ert-deftest ut-contacts-changed-by-another-client-are-asked-for ()
  (ut-with
    (ut-people (ut-person "mira"))
    (ut-note 'contact/changed :id "sam")
    (should gossip-ui--refresh-timer)))

(ert-deftest ut-losing-the-daemon-is-said-and-costs-no-words ()
  (ut-with
    (ut-open "mira")
    (insert "half a thought")
    (setq ut-live nil)
    (gossip--on-shutdown nil)
    (should (equal (gossip-ui--draft) "half a thought"))
    (should (string-match-p "not connected" (gossip-ui--header)))
    (ut-sees "not connected to gossipd" gossip-status--name)
    (ut-misses "online" gossip-status--name)))

(ert-deftest ut-shared-documents-are-listed-and-open ()
  (ut-with
    (ut-answer 'doc/list (vector (list :id "d1" :name "notes.org" :state "invited" :inviter "mira"
                                       :members (vector (list :id "mira" :name "mira" :online t)))))
    (ut-sees "Shared documents (1)")
    (ut-sees "you are invited, with mira")
    (let (joined)
      (cl-letf (((symbol-function 'gossip-doc-join) (lambda (doc &rest _) (setq joined (plist-get doc :id)))))
        (goto-char (point-max))
        (ut-type "p RET"))
      (should (equal joined "d1")))))

;;; Agents

(cl-defun ut-agent (id &rest more &key (online t) (mine t) (ts ut-now) &allow-other-keys)
  "An agent: ours unless MINE is nil.  MORE is added to what is known of it."
  (append (cl-loop for (k v) on more by #'cddr unless (memq k '(:online :mine :ts)) append (list k v))
          (list :id id :name (if mine (cadr (split-string id "/")) id) :kind "agent" :mine (if mine t :json-false)
                :online (if online t :json-false) :unread 0 :undelivered 0 :turned-away :json-false :files "default"
                :last (list :body "is it ready?" :kind "chat" :ts ts :mine :json-false
                            :from (if mine id "me/claude") :from-name (if mine "claude" "claude")
                            :to "sam/rev" :to-name "sam/rev"))))

(defun ut-agents (&rest claude)
  "Claude (known as CLAUDE says) and bot are ours, sam has an agent too."
  (ut-people (ut-person "sam" :ts (- ut-now 500))
             (append (list :about "reviews" :last nil) (ut-agent "sam/rev" :mine nil))
             (ut-person "mira" :ts (- ut-now 90))
             (append claude
                     (ut-agent "me/claude" :about "the api" :program "Claude Code 2.1" :folder "/work/api"
                               :since (- ut-now 60) :sessions 1 :sent 14 :received 12))
             (ut-agent "me/bot" :online nil :ts (- ut-now 900))))

(defun ut-talks (&rest talks)
  "Let the daemon list the conversations TALKS, each as (ID LAST . MORE)."
  (gossip-talks--set
   (vconcat (mapcar (lambda (talk)
                      (let ((sides (gossip-talks--sides (car talk))))
                        (append (cddr talk)
                                (list :id (car talk) :as (or (car sides) "") :with (cdr sides) :with-name (cdr sides)
                                      :last (cadr talk)))))
                    talks))))

(cl-defun ut-said (key from to body &rest more)
  (append more (list :id key :key key :from from :from-name (string-remove-prefix "me/" from)
                     :to to :to-name (string-remove-prefix "me/" to) :kind "chat" :body body :ts ut-now)))

(defun ut-times (what)
  "How often WHAT is in this buffer."
  (1- (length (split-string (ut-text) (regexp-quote what)))))

(ert-deftest ut-agents-and-people-are-told-apart ()
  (ut-with
    (ut-agents)
    (should (string-match-p "People (2)\\(?:.\\|\n\\)*mira +person +online\\(?:.\\|\n\\)*sam +person +online" (ut-text)))
    (should (string-match-p "Agents (3)\\(?:.\\|\n\\)*bot +agent +offline\\(?:.\\|\n\\)*claude +agent +running" (ut-text)))
    (ut-agents :doing '(:state "waiting" :with "sam/rev"))
    (ut-sees "waits for sam/rev")
    (ut-open "me/claude")
    (dolist (s '("claude" "waits for sam/rev" "the api" "/work/api" "14 sent, 12 received"))
      (should (string-match-p (regexp-quote s) (gossip-ui--header))))
    (ut-open "me/bot")
    (should (string-match-p "bot  offline" (gossip-ui--header)))
    (ut-open "sam/rev")
    (should (string-match-p "sam/rev  running" (gossip-ui--header)))))

;; An agent that is there may still not be told that somebody wrote.
(ert-deftest ut-whether-an-agent-is-told-and-has-read-is-shown ()
  (ut-with
    (let ((last (list :body "and the codes" :kind "chat" :ts ut-now :mine t))
          (mine (lambda (id body) (ut-said id "me" "me/claude" body :delivered t :from-name "Ann"))))
      ;; No reason to worry about one that is told: it will get to them.
      (dolist (how '((t . gossip-dim-face) (:json-false . gossip-warn-face)))
        (ut-agents :last last :listening (car how) :behind 2 :read (list :upto 3 :ts 0.0))
        (goto-char (point-min))
        (search-forward "2 it hasn't read")
        (should (eq (get-text-property (1- (point)) 'face) (cdr how))))
      (ut-sees "not listening")
      (ut-open "me/claude" (funcall mine "m3" "hello") (funcall mine "m4" "the endpoint") (funcall mine "m5" "and the codes"))
      (should (string-match-p "claude  not listening  sees messages only when you use it" (gossip-ui--header)))
      (should (= 2 (ut-times "  not read yet")))
      (ut-sees "Nothing tells claude about new messages")
      (let ((exec-path nil) shown)
        (cl-letf (((symbol-function 'message) (lambda (&rest args) (setq shown (apply #'format args)))))
          (goto-char (point-min))
          (search-forward "Make it listen")
          (push-button (1- (point))))
        (should (equal (current-kill 0) "claude plugin install gossip --marketplace yelobat/gossip"))
        (should (string-match-p "isn't on your PATH" shown)))
      ;; Once it is told, and has read.
      (ut-agents :last last :listening t :behind 0 :read (list :upto 5 :ts ut-now))
      (should (string-match-p "claude  listening  messages wake it" (gossip-ui--header)))
      (ut-sees (concat "read " (format-time-string "%H:%M" ut-now)))
      (dolist (gone '("not read" "Nothing tells" "Make it listen" "delivered")) (ut-misses gone))
      ;; Not today: a time alone would say so.
      (let ((then (- ut-now (* 2 86400))))
        (ut-agents :last last :listening t :behind 0 :read (list :upto 5 :ts then))
        (ut-sees (concat "read " (gossip-ui--when then) "\n"))
        (ut-misses (format-time-string "read %H:%M" then)))
      ;; From before it said what it reads: an older version said so of what
      ;; the agent never got to see.
      (ut-agents :last last :listening t :behind 0 :read (list :upto 5 :ts 0.0))
      (ut-sees "delivered")
      (ut-misses "  read")
      ;; It is told, and will get to them.
      (ut-agents :last last :listening t :behind 2 :read (list :upto 3 :ts ut-now))
      (ut-sees "not read yet")
      (ut-misses "Nothing tells")
      ;; One that isn't there at all.
      (ut-agents :online nil :last last :listening :json-false :behind 2 :read nil)
      (should (string-match-p "offline" (gossip-ui--header)))
      (should (= 3 (ut-times "  not read yet")))
      (ut-misses "Make it listen"))))

(ert-deftest ut-what-is-new-elsewhere-is-in-view-however-much-there-is-to-say ()
  (ut-with
    (cl-letf (((symbol-function 'gossip-ui--width) (lambda () 90)))
      (ut-agents :folder (concat "/work/" (make-string 200 ?x)))
      (ut-open "me/claude")
      (gossip-ui--set-people (vconcat (mapcar (lambda (p) (if (equal (plist-get p :id) "mira") (append '(:unread 1) p) p)) gossip-ui--people)))
      (should (string-match-p "the api · /work/x+….*mira wrote to you" (gossip-ui--header)))
      (should (<= (string-width (gossip-ui--header)) 90)))))

(ert-deftest ut-an-agents-conversations-can-be-followed ()
  (ut-with
    (ut-agents)
    (ut-talks (list "claude|sam/rev" (ut-said "a1" "me/claude" "sam/rev" "is it ready?")))
    (ut-open "claude|sam/rev" (ut-said "a1" "me/claude" "sam/rev" "is it ready?" :delivered t))
    (should (equal (buffer-name) "*gossip: claude and sam/rev*"))
    (should (string-match-p "claude and sam/rev  running; running" (gossip-ui--header)))
    (ut-sees "claude  ")
    (ut-note 'msg/received :key "a2" :id "a1" :from "sam/rev" :from-name "sam/rev" :to "me/claude" :to-name "claude"
             :kind "chat" :body "nearly" :ts ut-now)
    (ut-sees "sam/rev  ")
    (ut-sees "nearly")
    (apply #'ut-note 'msg/sent (ut-said "a3" "me/claude" "sam/rev" "thanks"))
    (ut-sees "thanks  sending")
    (ut-note 'msg/delivered :key "a3" :msg-id "a3" :from "me/claude" :to "sam/rev")
    (ut-sees "thanks  delivered")
    (ut-misses "You")
    ;; What it says to anyone else is elsewhere.
    (apply #'ut-note 'msg/sent (ut-said "a4" "me/claude" "sam" "hello, person"))
    (ut-misses "hello, person")
    ;; None of it is in the conversation with sam.
    (ut-open "sam")
    (ut-misses "nearly")))

(ert-deftest ut-only-messages-to-you-are-announced ()
  (ut-with
    (ut-agents)
    (let* ((heard nil)
           (gossip-message-functions (list (lambda (m) (push (plist-get m :body) heard)))))
      (apply #'ut-note 'msg/received (ut-said "b1" "sam/rev" "me/claude" "for claude"))
      (apply #'ut-note 'msg/received (ut-said "b2" "me/claude" "me" "for you"))
      (should (equal heard '("for you"))))))

(ert-deftest ut-a-file-for-an-agent-waits-on-its-page ()
  (ut-with
    (ut-agents)
    (ut-open "mira")
    (ut-note 'file/incoming :id "o1" :from "sam/rev" :from-name "sam/rev" :to "me/claude" :name "plan.txt" :size 5)
    (should (string-match-p "sam/rev sent claude a file" (gossip-ui--header)))
    (ut-type "TAB")
    (should (equal gossip--chat-peer-id "claude|sam/rev"))
    (ut-type "C-c C-a")
    (should (equal (nth 1 (ut-take 'file/respond)) '(:id "o1" :accept t)))))

(ert-deftest ut-agents-are-managed-as-agents ()
  (ut-with
    (ut-agents)
    ;; On this computer there is nothing to send.
    (should-error (gossip-send-file "/tmp/x" (gossip-ui--person "me/claude")) :type 'user-error)
    (should-error (gossip-remove-contact (gossip-ui--person "sam/rev")) :type 'user-error)
    ;; Files are allowed per person, and documents are for people.
    (cl-letf (((symbol-function 'gossip-contacts) (lambda () gossip-ui--people)))
      (should (equal (mapcar #'car (gossip--choices #'gossip-ui--human-p)) '("mira" "sam")))
      (should (equal (mapcar #'car (gossip--choices))
                     '("claude (your agent)" "bot (your agent, not running)" "mira" "sam" "sam/rev (agent)"))))
    (let (said)
      (cl-letf (((symbol-function 'message) (lambda (f &rest args) (push (apply #'format f args) said))))
        (ut-note 'contact/changed :id "zoe" :name "zoe" :added-by "claude")
        (ut-note 'contact/changed :id "yan" :name "yan" :added-by "")
        (let ((gossip-data-directory "/x y/gossip")) (gossip-add-agent)))
      (should (member "gossip: claude added zoe to your contacts" said))
      (should-not (seq-some (lambda (s) (string-search "yan" s)) said))
      (should (string-match-p "\\`claude mcp add gossip -- .*gossip-mcp.* --data-dir .*/x\\\\ y/gossip\\'" (current-kill 0))))))

(ert-deftest ut-what-waits-for-an-update-says-so ()
  "A contact with an older gossip gets what people write, but not agents."
  (ut-with
    (ut-people (append '(:outdated t) (ut-person "sam")) (ut-agent "me/claude"))
    (ut-open "claude|sam" (ut-said "a1" "me/claude" "sam" "hello sam" :delivered :json-false))
    (ut-sees "hello sam  waits until sam updates gossip")
    (ut-open "sam" (ut-said "a2" "me" "sam" "from me" :delivered :json-false))
    (ut-sees "from me  sending")))

(ert-deftest ut-starting-says-what-has-to-wait ()
  (let (said gossip--connection gossip--node-id)
    (cl-letf (((symbol-function 'gossip--make-connection) (lambda () 'fake))
              ((symbol-function 'gossip--live-p) (lambda () nil))
              ((symbol-function 'gossip-ui--started) #'ignore)
              ((symbol-function 'jsonrpc-request) (lambda (&rest _) '(:node-id "me" :warning "Relays are off.")))
              ((symbol-function 'message) (lambda (f &rest args) (push (apply #'format f args) said))))
      (gossip-daemon-start))
    (should (equal said '("gossip: up as me.  Relays are off.")))))

(ert-deftest ut-an-existing-profile-is-kept-and-others-share-the-common-one ()
  (let* ((user-emacs-directory (file-name-as-directory (make-temp-file "ut" t)))
         (process-environment (cons "XDG_DATA_HOME=/data" process-environment)))
    (unwind-protect
        (progn
          (unless (eq system-type 'windows-nt)
            (should (equal (gossip--default-directory) "/data/gossip")))
          (make-directory (expand-file-name "gossip" user-emacs-directory))
          (should (equal (gossip--default-directory) (expand-file-name "gossip/" user-emacs-directory))))
      (delete-directory user-emacs-directory t))))

;;; Other names

(ert-deftest ut-a-label-is-shown-wherever-the-name-was ()
  (ut-with
    (ut-agents :label "Handbook")
    (ut-open "me/claude" (ut-msg "2" "me/claude" "hello too"))
    (should (string-match-p "Handbook (claude)" (gossip-ui--header)))
    (should (equal (buffer-name) "*gossip: Handbook*"))
    (ut-note 'file/incoming :id "f" :from "sam" :from-name "sam" :to "me/claude" :name "a.zip" :size 5)
    (ut-open "claude|sam")
    (should (equal (buffer-name) "*gossip: Handbook and sam*"))
    (ut-sees "For Handbook, not saved")
    (gossip)
    ;; Its own name finds it too.
    (cl-letf (((symbol-function 'gossip--request)
               (lambda (&rest _) (vector (ut-agent "me/claude" :label "Handbook")))))
      (should (assoc "Handbook (claude, your agent)" (gossip--choices))))
    ;; Changed while it is open.
    (ut-agents :label "Docs")
    (with-current-buffer (gethash "me/claude" gossip--chat-buffers)
      (should (equal (buffer-name) "*gossip: Docs*"))
      (should (string-match-p "Message Docs" (overlay-get gossip-ui--hint 'after-string)))
      (ut-sees "Docs  "))
    (should (get-buffer "*gossip: Docs and sam*"))
    (ut-agents)
    (should (get-buffer "*gossip: claude*"))
    (ut-misses "Docs" gossip-status--name)))

(ert-deftest ut-what-was-held-back-says-so ()
  (ut-with
    (ut-agents)
    (ut-open "me/claude" (append (ut-msg "1" "sam/rev" "psst") '(:to "me/claude" :to-name "claude" :held t)))
    (ut-sees "psst")
    (ut-sees "Held back: claude talks only to others in its group")))

(provide 'ui-test)
;;; ui-test.el ends here
