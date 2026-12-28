;;; agent-smoke.el --- a human in Emacs talks to a gossip-mcp agent  -*- lexical-binding: t -*-
;; The human half of tests/agent-smoke.sh; the agent half is agent-smoke.py.
;; The two sides take turns through chat messages and files in GOSSIP_DIR.

(require 'gossip)

(defvar smoke-dir (getenv "GOSSIP_DIR"))
(defvar smoke-received nil "Chat bodies received, newest first.")
(defvar smoke-files nil "Paths reported by file/received.")

(defun smoke-file (name) (expand-file-name name smoke-dir))

(defun smoke-write (name text)
  (with-temp-file (smoke-file (concat name ".tmp")) (insert text))
  (rename-file (smoke-file (concat name ".tmp")) (smoke-file name) t))

(defun smoke-await (predicate timeout what)
  (let ((deadline (+ (float-time) timeout)))
    (while (not (funcall predicate))
      (when (> (float-time) deadline)
        (error "[human] timed out waiting for %s (got %S)" what smoke-received))
      (accept-process-output nil 0.2))))

(defun smoke-await-file (name timeout)
  (smoke-await (lambda () (file-exists-p (smoke-file name))) timeout name)
  (with-temp-buffer
    (insert-file-contents (smoke-file name))
    (string-trim (buffer-string))))

(defun smoke-await-body (body timeout)
  (smoke-await (lambda () (member body smoke-received)) timeout body))

(defun smoke-same-bytes (a b)
  (equal (with-temp-buffer (set-buffer-multibyte nil) (insert-file-contents-literally a) (buffer-string))
         (with-temp-buffer (set-buffer-multibyte nil) (insert-file-contents-literally b) (buffer-string))))

(defun smoke-contact (name)
  "What the daemon knows of NAME, or nil."
  (seq-find (lambda (c) (equal (plist-get c :name) name)) (gossip-contacts)))

(defun smoke-online-p (id)
  (seq-some (lambda (c) (and (equal (plist-get c :id) id) (eq (plist-get c :online) t)))
            (append (gossip--request 'contact/list nil) nil)))

(let ((gossip-data-directory (smoke-file "human")))
  (setq gossip-daemon-command
        (list "env" "GOSSIPD_NO_DISCOVERY=1" "GOSSIPD_BIND=127.0.0.1:47311"
              (getenv "GOSSIPD_BIN")))
  (setq gossip-display-name "human")
  (add-hook 'gossip-message-functions
            (lambda (msg) (push (plist-get msg :body) smoke-received)))
  (add-hook 'gossip-notification-functions
            (lambda (method params)
              (when (eq method 'file/received)
                (setq smoke-files (append smoke-files (append (plist-get params :paths) nil))))
              nil))                     ; let gossip.el handle it too
  (gossip-daemon-start)
  (smoke-write "ticket-human" (gossip-my-ticket))
  (let* ((ana (gossip-add-contact (smoke-await-file "ticket-agent" 60) "ana"))
         (bot (progn (smoke-await-file "agent-ready" 60)
                     (smoke-await (lambda () (smoke-contact "ana/bot")) 60 "word of ana's agent")
                     (smoke-contact "ana/bot")))
         (id (plist-get bot :id)))

    ;; 1. plain chat both ways, rendered in the normal chat buffer
    (gossip-send id "hello agent")
    (smoke-await-body "hello human" 60)
    (smoke-await (lambda ()
                   (with-current-buffer (gossip--chat-buffer id "ana/bot")
                     (string-match-p "hello human" (buffer-string))))
                 10 "agent's reply in the chat buffer")
    (message "[human] 1 chat ok")

    ;; 2. unicode / multi-line / quotes survive the trip to the agent
    (gossip-send id "héllo \"agent\"\nsecond line ✓")
    (smoke-await-body "echo ok" 60)
    (message "[human] 2 unicode ok")

    ;; 3. the agent sends the human a file
    (gossip-send id "send me a file")
    (smoke-await (lambda () smoke-files) 60 "file from the agent")
    (unless (smoke-same-bytes (car smoke-files) (smoke-file "agent-out.bin"))
      (error "[human] file from the agent differs"))
    (message "[human] 3 file from agent ok")

    ;; 4. the human sends the agent a folder
    (gossip-send-file (list (smoke-file "human-out")) bot)
    (smoke-await-body "files ok" 60)
    (message "[human] 4 folder to agent ok")

    ;; 5. a message sent while the agent is offline arrives when it returns
    (gossip-send id "go offline")
    (smoke-await-body "bye" 60)
    (smoke-await (lambda () (not (or (smoke-online-p id) (smoke-online-p (plist-get ana :id))))) 30 "agent offline")
    (let (status)
      (gossip-send id "while you were away"
                   :on-result (lambda (r) (setq status (plist-get r :status))))
      (smoke-await (lambda () status) 10 "send result")
      (unless (equal status "queued")
        (error "[human] expected queued while the agent is offline, got %s" status)))
    (unless (string-match-p "ana/bot (1 not delivered yet)" (gossip-list-contacts))
      (error "[human] the contact list hides the waiting message: %s" (gossip-list-contacts)))
    (smoke-write "sent-while-away" "ok")
    (smoke-await-body "back: while you were away" 90)
    (when (string-match-p "not delivered" (gossip-list-contacts))
      (error "[human] still shown as waiting: %s" (gossip-list-contacts)))
    (message "[human] 5 offline delivery ok")

    ;; 6. an agent of our own: what it says and hears is ours to see
    (smoke-await-file "helper-talked" 60)
    (let ((helper (smoke-contact "helper")))
      (unless (and (eq (plist-get helper :mine) t) (eq (plist-get helper :online) t))
        (error "[human] what is this: %S" helper))
      (when (member "bot here" smoke-received)
        (error "[human] heard what was said to the helper"))
      (with-current-buffer (gossip--chat-buffer (plist-get helper :id) "helper")
        (smoke-await (lambda ()
                       (string-match-p "helper → ◆ ana/bot[^z-a]*helper here[^z-a]*ana/bot → ◆ helper[^z-a]*bot here"
                                       (buffer-string)))
                     10 "what the helper said and heard"))
      (gossip-send (plist-get helper :id) "well done"))
    (smoke-await-body "thank you" 60)
    (message "[human] 6 our own agent ok")

    ;; 7. a removed contact is gone, and their agents with them
    (cl-letf (((symbol-function 'yes-or-no-p) #'always))
      (gossip-remove-contact ana))
    (unless (equal (mapcar (lambda (c) (plist-get c :name)) (gossip-contacts)) '("helper"))
      (error "[human] still there: %S" (gossip-contacts)))
    (message "[human] 7 contact removed ok"))

  (smoke-write "done-human" "ok")
  ;; An agent that loses gossipd ends with an error, as it should.
  (smoke-await-file "helper-closed" 60)
  (gossip-daemon-stop)
  (message "AGENT SMOKE OK (human)"))
