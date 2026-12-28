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
  (gossip--dispatch-notification nil method params))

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
  (list :id id :from from :kind kind :body body :ts ts :failed failed
        :delivered (if delivered t :json-false)))

(defmacro ut-with (&rest body)
  "Run BODY with mira (online) and sam (away) as contacts, on the home screen."
  (declare (indent 0))
  `(let ((ut-asked nil) (ut-live t) (gossip--connection 'fake) (gossip--node-id "me")
         (gossip-animate nil) (gossip-ui--offers nil) (gossip-ui--people nil)
         (gossip--transfers (make-hash-table :test #'equal))
         (gossip--chat-buffers (make-hash-table :test #'equal)))
     (cl-letf (((symbol-function 'jsonrpc-async-request) #'ut-async)
               ((symbol-function 'jsonrpc-request) (lambda (_c method &rest _) (error "Blocking request: %s" method)))
               ((symbol-function 'gossip--live-p) (lambda () ut-live))
               ((symbol-function 'gossip-ensure) (lambda () 'fake))
               ((symbol-function 'float-time) (lambda (&optional time) (if time (time-convert time 'integer) ut-now)))
               ((symbol-function 'frame-focus-state) (lambda (&rest _) t)))
       (unwind-protect
           (save-window-excursion
             (delete-other-windows)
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

(ert-deftest ut-home-shows-who-and-what-is-new ()
  (ut-with
    (ut-people (ut-person "mira" :unread 2) (ut-person "sam" :online nil :undelivered 1 :ts 5.0))
    (dolist (s '("1 of 2 online" "● mira" "hello from mira" "○ sam" "1 not delivered yet"))
      (ut-sees s))
    (should (string-match-p " 2 " (ut-text)))
    (should (string-match-p "2" (gossip-ui--mode-line)))
    ;; Whoever wrote last comes first, whatever order they were listed in.
    (ut-people (ut-person "sam" :ts 5.0) (ut-person "mira"))
    (should (< (string-match "mira" (ut-text)) (string-match "sam" (ut-text))))))

(ert-deftest ut-ret-opens-the-person-at-point ()
  (ut-with
    ;; The first person, without looking for them.
    (should (equal (get-text-property (point) 'gossip-person) "mira"))
    (ut-type "n")
    (should (equal (get-text-property (point) 'gossip-person) "sam"))
    (ut-type "p")
    (should (equal (get-text-property (point) 'gossip-person) "mira"))
    (goto-char (point-min))
    (search-forward "hello from sam")
    (ut-type "RET")
    (should (equal gossip--chat-peer-id "sam"))))

(ert-deftest ut-an-empty-home-says-how-to-begin ()
  (ut-with
    (ut-people)
    (ut-sees "Copy my ticket")
    (ut-sees "Add someone")))

(ert-deftest ut-a-message-goes-out-and-shows-how-far-it-got ()
  (ut-with
    (ut-open "mira" (ut-msg "1" "mira" "are you there?") (ut-msg "2" "me" "yes"))
    (ut-sees "are you there?")
    (ut-sees "yes  ”“ delivered")
    (insert "on my way")
    (ut-type "RET")
    (should (equal (nth 1 (ut-take 'msg/send)) '(:to "mira" :kind "chat" :body "on my way")))
    (ut-misses "on my way")
    (dotimes (_ 2)
      (ut-note 'msg/sent :id "3" :to "mira" :to-name "mira" :kind "chat" :body "on my way" :ts ut-now))
    (ut-sees "on my way  ”“ sending")
    (should (= 2 (length (split-string (ut-text) "on my way"))))
    (ut-note 'msg/delivered :to "mira" :msg-id "3")
    (ut-sees "on my way  ”“ delivered")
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

(ert-deftest ut-an-offer-can-be-answered-at-home ()
  (ut-with
    (ut-offer "o1" "sam")
    (ut-sees "Waiting for you")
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

(ert-deftest ut-an-offer-can-be-answered-with-a-key-at-home ()
  (ut-with
    (should-error (ut-type "a"))
    (ut-offer "o1" "sam")
    (ut-offer "o2" "mira")
    (goto-char (point-min))
    (search-forward "from mira")
    (ut-type "a")
    (should (equal (nth 1 (ut-take 'file/respond)) '(:id "o2" :accept t)))
    (goto-char (point-min))
    (ut-type "n d")
    (should (equal (nth 1 (ut-take 'file/respond)) '(:id "o1" :accept :json-false)))
    ;; Elsewhere on it, RET shows who sent it.
    (ut-type "RET")
    (should (equal gossip--chat-peer-id "sam"))))

(ert-deftest ut-the-cursor-stays-among-the-items-when-one-goes ()
  (ut-with
    (ut-offer "o1" "sam")
    (ut-offer "o2" "mira")
    (goto-char (point-min))
    (search-forward "from sam")
    (ut-note 'file/answered :id "o1" :accepted t)
    (should (equal (get-text-property (point) 'gossip-offer) "o2"))
    (ut-note 'file/answered :id "o2" :accepted t)
    (should (equal (get-text-property (point) 'gossip-person) "mira"))))

(ert-deftest ut-a-terminal-that-hides-its-colours-counts-as-black-or-white ()
  (cl-letf (((symbol-function 'face-background) (lambda (&rest _) "unspecified-bg"))
            ((symbol-function 'face-foreground) (lambda (&rest _) "unspecified-fg"))
            ((symbol-function 'frame-parameter) (lambda (&rest _) 'dark)))
    (should (equal (gossip-ui--colour 'default t) "#000000"))
    (should (equal (gossip-ui--colour 'default) "#ffffff"))))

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
    (ut-people (ut-person "mira") (ut-person "sam" :unread 1))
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
    (should (ut-take 'msg/history))))

(ert-deftest ut-a-transfer-shows-its-progress ()
  (ut-with
    (ut-note 'transfer/update :id "t" :to "mira" :to-name "mira" :name "build.tar" :files 1
             :size 1000 :sent 500 :state "sending" :started ut-now)
    (ut-sees "build.tar")
    (ut-sees "50%")
    ;; It stays in view while it is about to go on, not for days.
    (dolist (to '("mira" "sam"))
      (ut-note 'transfer/update :id to :to to :to-name to :name (concat "for-" to) :files 1
               :size 1000 :sent 0 :state "waiting" :started ut-now))
    (ut-sees "for-mira")
    (ut-misses "for-sam")))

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
      (gossip-ui--home-buffer)
      (ut-sees "sam" gossip-ui--home-name))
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
    (ut-sees "yes  ”“ delivered")))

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
    (gossip-ui--home-buffer)
    (ut-sees "Not connected" gossip-ui--home-name)
    (ut-misses "online" gossip-ui--home-name)))

(ert-deftest ut-shared-documents-are-listed-and-open-from-home ()
  (ut-with
    (ut-answer 'doc/list (vector (list :id "d1" :name "notes.org" :state "invited" :inviter "mira"
                                       :members (vector (list :id "mira" :name "mira" :online t)))))
    (ut-sees "Shared documents")
    (ut-sees "notes.org")
    (let (joined)
      (cl-letf (((symbol-function 'gossip-doc-join) (lambda (doc &rest _) (setq joined (plist-get doc :id)))))
        ;; Two people come first; the keys land at the start of the line.
        (goto-char (point-min))
        (ut-type "n n n RET"))
      (should (equal joined "d1")))))

(provide 'ui-test)
;;; ui-test.el ends here
