;;; gossip.el --- Serverless P2P messaging for Emacs -*- lexical-binding: t -*-
;;
;; Copyright (C) 2025 Luke Holland
;;
;; Author: Luke Holland
;; Maintainer: Luke Holland
;; Created: September 07, 2025
;; Modified: September 30, 2025
;; Version: 0.1.0
;; Keywords: lisp tools
;; Homepage: https://github.com/yelobat/gossip
;; Package-Requires: ((emacs "28.1"))
;; SPDX-License-Identifier: MIT
;;
;; This file is not part of GNU Emacs.
;;
;;; Commentary:
;;
;; `M-x gossip' shows your contacts, what is new and files waiting for an
;; answer.  This file talks to the daemon, gossipd, and holds the commands;
;; gossip-ui.el draws the screens, gossip-blobs.el shows everyone at once, and
;; gossip-doc.el edits buffers together.
;;
;;; Code:

(require 'jsonrpc)
(require 'transient)
(require 'cl-lib)
(require 'subr-x)
(require 'dired)

(defgroup gossip nil
  "Serverless P2P messaging for Emacs."
  :group 'comm
  :prefix "gossip-")

(defcustom gossip-daemon-command '("gossipd")
  "Command to launch the gossip daemon."
  :type '(repeat string))

(defun gossip--common-directory ()
  "Where the terminal app and agents keep your account."
  (let ((windows (and (eq system-type 'windows-nt) (getenv "APPDATA"))))
    (expand-file-name "gossip" (or windows (getenv "XDG_DATA_HOME") "~/.local/share"))))

(defun gossip--default-directory ()
  "The account that Emacs had for itself, if there is one, or the common one."
  (let ((own (expand-file-name "gossip/" user-emacs-directory)))
    (if (file-directory-p own) own (gossip--common-directory))))

(defcustom gossip-data-directory (gossip--default-directory)
  "Directory of your account: its keys and messages.
The terminal app and your agents use the same one, unless told otherwise."
  :type 'directory)

(defcustom gossip-display-name (user-login-name)
  "Display name announced to contacts."
  :type 'string)

(defcustom gossip-bind-address nil
  "IP:PORT to bind, or nil for every interface on a port gossip picks once.
It picks the port on the first start and asks for it again on later ones."
  :type '(choice (const :tag "Automatic (default)" nil) string))

(defcustom gossip-dial-backoff-initial 1.0
  "Initial delay in seconds before redialing an unreachable peer."
  :type 'number)

(defcustom gossip-dial-backoff-max 300.0
  "Maximum amount of seconds for the redial backoff."
  :type 'number)

(defcustom gossip-dial-backoff-multiplier 2.0
  "Factor applied to the redial delay after each failed attempt."
  :type 'number)

(defcustom gossip-dial-backoff-jitter 0.2
  "Random jitter applied to each redial delay."
  :type 'number)

(defcustom gossip-dial-backoff-max-attempts 0
  "Pause delivery to a peer after this many failed attempts, or 0 to never.
Paused messages stay queued until you message them again or they reconnect."
  :type 'natnum)

(defcustom gossip-allow-relays nil
  "If non-nil, permit relayed transport as a fallback."
  :type 'boolean)

(defcustom gossip-relay-urls nil
  "Relays used when `gossip-allow-relays' is non-nil.
Each is an http(s) URL, or \"public\" for the ones run by the makers of iroh,
gossip's network library.  A relay connects you to contacts you can't reach
directly, if they use one too.  Whoever runs it can see who talks to whom and
when, but not what is said."
  :type '(repeat string))

(defcustom gossip-enable-tor nil
  "If non-nil, run the Tor transport alongside direct."
  :type 'boolean)

(defcustom gossip-advertised-addresses nil
  "Extra static addresses to publish as directly reachable."
  :type '(repeat string))

(defface gossip-self-face
  '((t :inherit font-lock-keyword-face :weight bold))
  "Face for your own name in chat buffers.")

(defface gossip-peer-face
  '((t :inherit font-lock-function-name-face :weight bold))
  "Face for peer names in chat buffers.")

(declare-function gossip-ui--answered "gossip-ui")
(declare-function gossip-ui--dot "gossip-ui")
(declare-function gossip-ui--pages "gossip-ui")
(declare-function gossip-ui--ours-p "gossip-ui")
(declare-function gossip-ui--human-p "gossip-ui")
(declare-function gossip-ui--agent-p "gossip-ui")
(declare-function gossip-ui--own-p "gossip-ui")
(declare-function gossip-ui--arrived "gossip-ui")
(declare-function gossip-ui--delivered "gossip-ui")
(declare-function gossip-ui--draw-home-if-any "gossip-ui")
(declare-function gossip-ui--line "gossip-ui")
(declare-function gossip-ui--offered "gossip-ui")
(declare-function gossip-ui--refresh "gossip-ui")
(declare-function gossip-ui--reload "gossip-ui")
(declare-function gossip-ui--said "gossip-ui")
(declare-function gossip-ui--shown-chat-p "gossip-ui")
(declare-function gossip-ui--started "gossip-ui")
(declare-function gossip-ui--stopped "gossip-ui")
(declare-function gossip-ui--transfer-updated "gossip-ui")
(defvar gossip-ui--people)

(defvar gossip--connection nil
  "Connection to gossipd, or nil.")

(defvar gossip--node-id nil
  "This node's public key id, as reported by the daemon.")

(defvar gossip--kind-handlers (make-hash-table :test #'equal)
  "Map of payload kind to handler function.")

(defvar gossip--chat-buffers (make-hash-table :test #'equal)
  "Map of peer id to chat buffer.")

(defvar gossip-message-functions nil
  "Message hook run with each incoming message.")

(defvar gossip-delivery-functions nil
  "Message hook run with a plist when a queued message is delivered.")

(defvar gossip-presence-functions nil
  "Message hook run with a plist when a peer's presence changes.")

(defvar gossip-queue-functions nil
  "Message hook run with a plist on each redelivery attempt.")

(defvar gossip-tor-status-functions nil
  "Message hook run with a plist on tor bootstrap progress.")

(defvar gossip-notification-functions nil
  "Hook run with METHOD and PARAMS for every daemon notification.")

(defun gossip--live-p ()
  "Return non-nil if the daemon connection is usable."
  (and gossip--connection (jsonrpc-running-p gossip--connection)))

(defun gossip--on-shutdown (_conn)
  "Handle daemon shutdown."
  (setq gossip--connection nil)
  (gossip-ui--stopped)
  (message "gossip: daemon stopped"))

(defun gossip--control-file ()
  "Path to this profile's daemon control file (loopback port + token)."
  (expand-file-name "gossip.port" (expand-file-name gossip-data-directory)))

(defun gossip--read-control (file)
  "Return (PORT . TOKEN) parsed from control FILE, or nil if unreadable."
  (ignore-errors
    (with-temp-buffer
      (insert-file-contents file)
      (let ((lines (split-string (buffer-string) "\n" t)))
        (when (>= (length lines) 2)
          (cons (string-to-number (car lines)) (string-trim (nth 1 lines))))))))

(defun gossip--send-auth (process token)
  "Send the framed control-port auth message carrying TOKEN to PROCESS.
TOKEN is daemon-generated lowercase hex, so no JSON escaping is needed."
  (let ((body (format "{\"auth\":\"%s\"}" token)))
    (process-send-string
     process
     (format "Content-Length: %d\r\n\r\n%s" (string-bytes body) body))))

(defun gossip--attach ()
  "Return a process talking to the gossipd that runs already, or nil."
  (when-let* ((info (gossip--read-control (gossip--control-file))))
    (ignore-errors
      (let ((proc (make-network-process
                   :name "gossipd" :host "127.0.0.1" :service (car info)
                   :coding 'utf-8-emacs-unix :noquery t)))
        (gossip--send-auth proc (cdr info))
        proc))))

(defun gossip--daemon-log ()
  "The file gossipd reports problems to."
  (expand-file-name "gossipd.log" gossip-data-directory))

(defun gossip--daemon-process ()
  "Return a process talking to gossipd, starting it if need be.
It is not a child of this Emacs, which would take it along when it ends:
your agents and other apps use the same one."
  (or (gossip--attach)
      (let ((process-environment
             (append (list (concat "GOSSIPD_CONTROL=" (gossip--control-file)))
                     (and gossip-bind-address (list (concat "GOSSIPD_BIND=" gossip-bind-address)))
                     (unless (getenv "RUST_LOG") '("RUST_LOG=gossipd=warn"))
                     process-environment))
            (default-directory (file-name-as-directory (expand-file-name "~")))
            (deadline (+ (float-time) 15))
            process)
        (make-directory gossip-data-directory t)
        (apply #'call-process (car gossip-daemon-command) nil
               (list 0 (gossip--daemon-log)) nil (cdr gossip-daemon-command))
        (while (not (or (setq process (gossip--attach)) (> (float-time) deadline)))
          (sleep-for 0.05))
        (or process
            (error "%s did not start; see %s" (car gossip-daemon-command) (gossip--daemon-log))))))

(defun gossip--make-connection ()
  "Return a jsonrpc connection to gossipd, sharing a running daemon if any."
  (make-instance 'jsonrpc-process-connection
                 :name "gossip"
                 :process (gossip--daemon-process)
                 :notification-dispatcher #'gossip--dispatch-notification
                 :request-dispatcher #'gossip--dispatch-request
                 :on-shutdown #'gossip--on-shutdown))

;;;###autoload
(defun gossip-daemon-start ()
  "Start the gossip daemon and initialize the session."
  (interactive)
  (if (gossip--live-p)
      (message "gossip: daemon already running (node %s)" gossip--node-id)
    (setq gossip--connection (gossip--make-connection))
    (let ((reply (jsonrpc-request
                  gossip--connection 'init
                  (list :data-dir (expand-file-name gossip-data-directory)
                        :display-name gossip-display-name
                        :transport (list :allow-relays (if gossip-allow-relays
                                                           t :json-false)
                                         :relay-urls (vconcat gossip-relay-urls)
                                         :tor (list :enabled
                                                    (if gossip-enable-tor
                                                        t :json-false))
                                         :advertised-addrs
                                         (vconcat gossip-advertised-addresses))
                        :backoff (list :initial-seconds gossip-dial-backoff-initial
                                       :max-seconds gossip-dial-backoff-max
                                       :multiplier gossip-dial-backoff-multiplier
                                       :jitter gossip-dial-backoff-jitter
                                       :max-attempts gossip-dial-backoff-max-attempts)))))
      (setq gossip--node-id (plist-get reply :node-id))
      (gossip-ui--started)
      (message "gossip: up as %s%s" gossip--node-id
               (if-let* ((warning (plist-get reply :warning))) (concat ".  " warning) "")))))

(defun gossip-daemon-stop ()
  "Stop the gossip daemon, for your agents and other apps as well."
  (interactive)
  (let ((agents (seq-filter (lambda (p) (and (gossip-ui--own-p p) (eq (plist-get p :online) t))) gossip-ui--people)))
    (when (and agents (called-interactively-p 'any)
               (not (yes-or-no-p (format "This cuts off %s.  Stop gossip? "
                                         (mapconcat (lambda (p) (plist-get p :name)) agents ", ")))))
      (user-error "Still running"))
    (when (gossip--live-p)
      (ignore-errors (jsonrpc-request gossip--connection 'shutdown nil))
      (jsonrpc-shutdown gossip--connection))
    (setq gossip--connection nil)))

(defun gossip--leave ()
  "Let gossipd stop when Emacs does, unless others use it."
  (when (gossip--live-p)
    (ignore-errors (jsonrpc-request gossip--connection 'shutdown '(:if-last t) :timeout 3))))

(add-hook 'kill-emacs-hook #'gossip--leave)

(defun gossip-ensure ()
  "Return a live daemon connection, starting one if necessary."
  (unless (gossip--live-p)
    (gossip-daemon-start))
  gossip--connection)

(defun gossip--request (method &optional params)
  "Send synchronous METHOD with PARAMS, with friendly errors."
  (condition-case err
      (jsonrpc-request (gossip-ensure) method params)
    (jsonrpc-error
     (user-error "gossip: %s" (alist-get 'jsonrpc-error-message (cdr err))))))

(defun gossip-node-id ()
  "Return this node's id, ensuring the daemon is running."
  (gossip-ensure)
  gossip--node-id)

(defun gossip-contacts ()
  "Return the contact list as a list of plists.
Whoever has a label goes by it; `:real' is then their own name."
  (mapcar #'gossip-ui--labelled (gossip--request 'contact/list)))

(defun gossip-my-ticket ()
  "Return (and show) an invite ticket for this node."
  (interactive)
  (let* ((reply (gossip--request 'contact/makeTicket))
         (ticket (plist-get reply :ticket)))
    (kill-new ticket)
    (message "gossip: ticket copied to kill ring: %s%s" ticket
             (gossip--warning reply))
    ticket))

;;;###autoload
(defun gossip-add-agent ()
  "Copy the command that lets Claude Code sessions write from your account.
Run it in the folder where the agent works; it goes by the name of that
folder, and you see here everything it says and hears."
  (interactive)
  (let* ((gossipd (executable-find (car gossip-daemon-command)))
         (beside (and gossipd (expand-file-name "gossip-mcp" (file-name-directory (file-truename gossipd)))))
         (program (or (and beside (locate-file beside '("") exec-suffixes #'file-executable-p))
                      (executable-find "gossip-mcp") "gossip-mcp"))
         (dir (directory-file-name (expand-file-name gossip-data-directory)))
         (command (concat "claude mcp add gossip -- " (shell-quote-argument program)
                          (unless (equal dir (gossip--common-directory))
                            (concat " --data-dir " (shell-quote-argument dir))))))
    (kill-new command)
    (message "gossip: copied.  Run this in the folder where the agent works:\n%s" command)))

(defun gossip--warning (reply)
  "The warning in REPLY on a line of its own, or an empty string."
  (if-let* ((warning (plist-get reply :warning)))
      (concat "\nWarning: " warning)
    ""))

(defun gossip-add-contact (ticket &optional name)
  "Add a contact from TICKET, optionally naming them NAME."
  (interactive (list (read-string "Ticket: ")
                     (read-string "Name (optional): " nil nil nil)))
  (let ((contact (gossip--request
                  'contact/addTicket
                  (append (list :ticket ticket)
                          (and name (not (string-empty-p name))
                               (list :name name))))))
    (gossip-ui--refresh)
    (message "gossip: added %s (%s)%s"
             (plist-get contact :name) (plist-get contact :id)
             (gossip--warning contact))
    contact))

(cl-defun gossip-send (recipient body &key (kind "chat") on-result)
  "Send BODY to RECIPIENT under KIND, passing the reply plist to ON-RESULT."
  (jsonrpc-async-request
   (gossip-ensure) 'msg/send
   (list :to recipient :kind kind :body body)
   :success-fn (lambda (reply)
                 (when on-result (funcall on-result reply)))
   :error-fn (lambda (err)
               (message "gossip: send failed: %s"
                        (plist-get err :message)))))

(defun gossip-register-kind (kind handler)
  "Register HANDLER to run on each incoming message of KIND."
  (puthash kind handler gossip--kind-handlers))

(defun gossip-unregister-kind (kind)
  "Remove the handler for KIND."
  (remhash kind gossip--kind-handlers))

(defun gossip--dispatch-request (_conn method _params)
  "Daemon-to-Emacs requests are not part of the protocol yet."
  (jsonrpc-error "Unknown method: %s" method))

(defun gossip--dispatch-notification (_conn method params)
  "Route daemon notification METHOD with PARAMS."
  (unless (run-hook-with-args-until-success 'gossip-notification-functions method params)
    (gossip--dispatch-builtin method params)))

(defun gossip--dispatch-builtin (method params)
  "Handle the built-in daemon notification METHOD with PARAMS."
  (pcase method
    ('msg/received (gossip--handle-incoming params))
    ('msg/sent
     (gossip-ui--arrived params)
     (gossip-ui--refresh)
     (when (equal (plist-get params :kind) "file")
       (gossip--files-refresh-for (plist-get params :to))))
    ('msg/delivered
     (run-hook-with-args 'gossip-delivery-functions params)
     (gossip-ui--delivered params)
     (gossip-ui--refresh))
    ('contact/changed
     (gossip-ui--refresh)
     (when-let* ((agent (plist-get params :added-by))
                 ((not (string-empty-p agent))))
       (message "gossip: %s added %s to your contacts"
                (gossip-ui--line agent) (gossip-ui--line (plist-get params :name)))))
    ('msg/read (gossip-ui--refresh))
    ('file/incoming (gossip-ui--offered params))
    ('file/answered (gossip-ui--answered (plist-get params :id)))
    ('file/declined
     (message "gossip: declined file %s from %s"
              (gossip-ui--line (plist-get params :name))
              (gossip-ui--line (plist-get params :from-name))))
    ('file/received (gossip--handle-file-received params))
    ('tor/status
     (run-hook-with-args 'gossip-tor-status-functions params)
     (message "gossip: tor %s (%d%%)"
              (plist-get params :state) (plist-get params :percent)))
    ('peer/presence
     (run-hook-with-args 'gossip-presence-functions params)
     (gossip-ui--refresh))
    ('queue/update
     (run-hook-with-args 'gossip-queue-functions params)
     (gossip-ui--refresh))
    ;; For `gossip-blobs', once that is there.
    ('group/changed)
    ;; transfer/update says the same, and more.
    ((or 'transfer/progress 'transfer/waiting))
    ('transfer/update (gossip--transfer-updated params))
    ('transfer/failed
     (mapc #'gossip-ui--reload (gossip-ui--pages params))
     (gossip-ui--refresh)
     (message "gossip: could not send %s: %s"
              (gossip-ui--line (plist-get params :name))
              (gossip-ui--line (plist-get params :error))))
    ('log
     (message "gossipd[%s]: %s"
              (plist-get params :level) (plist-get params :message)))
    (_ (message "gossip: unhandled notification %S" method))))

(defun gossip--handle-incoming (msg)
  "Handle an incoming message plist MSG: hooks, then kind dispatch.
What your agents hear is shown with them, and otherwise left to them."
  (let* ((kind (or (plist-get msg :kind) "chat"))
         (to (plist-get msg :to))
         (yours (or (null to) (equal to gossip--node-id)))
         (handler (gethash kind gossip--kind-handlers)))
    (when yours
      (run-hook-with-args 'gossip-message-functions msg))
    (cond
     ((member kind '("chat" "file" "file-declined" "doc-invite"))
      (gossip-ui--arrived msg)
      (gossip-ui--refresh)
      (unless (or (not yours) (seq-some #'gossip-ui--shown-chat-p (gossip-ui--pages msg)))
        (message "gossip: %s: %s" (gossip-ui--called (plist-get msg :from) (plist-get msg :from-name))
                 (gossip-ui--said kind (plist-get msg :body)))))
     ((not yours))
     (handler (funcall handler msg))
     (t (message "gossip: message of unregistered kind %S from %s"
                 kind (plist-get msg :from-name))))))

(defvar-local gossip--chat-peer-id nil)
(defvar-local gossip--chat-peer-name nil)

(defun gossip--choices (&optional which)
  "Whom one can choose, as an alist of what to call them to their plists.
WHICH says of each whether it is one, if not everybody."
  (mapcar (lambda (c)
            (let ((notes (delq nil (list (plist-get c :real)
                                         (cond ((gossip-ui--own-p c) "your agent")
                                               ((gossip-ui--agent-p c) "agent"))
                                         (cond ((eq (plist-get c :online) t) nil)
                                               ((gossip-ui--agent-p c) "not running")
                                               (t "offline"))))))
              (cons (concat (plist-get c :name) (and notes (format " (%s)" (string-join notes ", "))))
                    c)))
          (seq-filter (or which #'identity) (gossip-contacts))))

(defun gossip--read-contact (&optional which)
  "Prompt for a contact or agent, of WHICH one can choose; return its plist."
  (let ((choices (gossip--choices which)))
    (cdr (assoc (completing-read "Contact: " choices nil t) choices))))

(defun gossip--not-ours (contact)
  "Whether CONTACT is on another computer than this."
  (not (gossip-ui--own-p contact)))

;;;###autoload
(defun gossip-send-region (start end)
  "Send the region between START and END to a chosen contact."
  (interactive "r")
  (let ((contact (gossip--read-contact))
        (text (buffer-substring-no-properties start end)))
    (gossip-send (plist-get contact :id) text)
    (message "gossip: region sent to %s" (plist-get contact :name))))

;;;###autoload
(defun gossip-send-file (files &optional contact)
  "Send FILES to CONTACT (prompted if nil) via the blob transfer channel.
FILES is a file or directory name, or a list of them; everything is
sent as one transfer, and directories keep their structure.  If the
contact is offline the transfer waits and starts when they reconnect."
  (interactive (list (read-file-name "Send file or directory: " nil nil t)))
  (let* ((files (mapcar #'expand-file-name (ensure-list files)))
         (contact (or contact (gossip--read-contact #'gossip--not-ours)))
         (who (plist-get contact :name)))
    (when (gossip-ui--ours-p (plist-get contact :id))
      (user-error "Your agents are on this computer: just tell them where the file is"))
    ;; Async with no timeout: the daemon walks folders before replying, and a
    ;; big tree must neither freeze Emacs nor trip the request timeout.
    (jsonrpc-async-request
     (gossip-ensure) 'blob/send
     (list :to (plist-get contact :id) :paths (vconcat files))
     :timeout nil
     :success-fn
     (lambda (reply)
       (message "gossip: %s"
                (if (equal (plist-get reply :status) "waiting")
                    (format "%s will send when %s comes online"
                            (plist-get reply :name) who)
                  (format "sending %s to %s" (plist-get reply :name) who))))
     :error-fn
     (lambda (err) (message "gossip: cannot send: %s" (plist-get err :message))))
    (message "gossip: preparing %d item%s for %s..."
             (length files) (if (cdr files) "s" "") who)))

;;;###autoload
(defun gossip-dired-send (contact)
  "Send the marked Dired files and directories (or the one at point) to CONTACT.
They go as a single transfer; see `gossip-send-file'."
  (interactive (list (gossip--read-contact #'gossip--not-ours)) dired-mode)
  (gossip-send-file (dired-get-marked-files) contact))

;;;###autoload
(defun gossip-downloads-directory ()
  "Show where received files are saved."
  (interactive)
  (message "gossip: received files are saved to %s"
           (plist-get (gossip--request 'status) :downloads-dir)))

;;;###autoload
(defun gossip-set-downloads-directory (dir)
  "Set DIR as the folder where received files are saved."
  (interactive "DSave received files to: ")
  (message "gossip: received files now saved to %s"
           (plist-get (gossip--request 'config/setDownloadsDir
                                       (list :path (expand-file-name dir)))
                      :downloads-dir)))

;;; Browsing files exchanged with a contact

(defvar-local gossip--files-peer nil
  "Contact plist (:id :name) whose files this Dired buffer lists.")

(defun gossip--files-paths (contact)
  "Return on-disk paths of files exchanged with CONTACT, newest first."
  (let ((files (gossip--request 'file/list (list :peer-id (plist-get contact :id)))))
    (nreverse
     (seq-filter #'file-exists-p
                 (seq-mapcat (lambda (f) (append (plist-get f :paths) nil))
                             files)))))

(defun gossip--files-revert (&rest _)
  "Re-query the daemon and re-list this gossip files Dired buffer."
  (if-let* ((paths (gossip--files-paths gossip--files-peer)))
      (progn (setq dired-directory (cons "~/" paths))
             (dired-revert))
    ;; Dired given no files lists the whole directory, so say so instead.
    (let ((inhibit-read-only t))
      (erase-buffer)
      (insert (format "  No files exchanged with %s are on disk any more.\n"
                      (plist-get gossip--files-peer :name))))))

;;;###autoload
(defun gossip-files (contact)
  "Open a Dired buffer of every file sent to or received from CONTACT.
Files that were never downloaded or have since been deleted are omitted.
In a chat buffer the contact defaults to the one being chatted with."
  (interactive
   (list (if gossip--chat-peer-id
             (list :id gossip--chat-peer-id :name gossip--chat-peer-name)
           (gossip--read-contact))))
  (let* ((name (format "*gossip files: %s*" (plist-get contact :name)))
         (buffer (get-buffer name)))
    (if (and buffer (buffer-local-value 'gossip--files-peer buffer))
        (with-current-buffer buffer (revert-buffer))
      (setq buffer
            (let ((paths (or (gossip--files-paths contact)
                             (user-error "No files exchanged with %s yet"
                                         (plist-get contact :name))))
                  ;; Dired finds buffers by directory: without this it would
                  ;; reuse (and hijack) the user's own Dired of ~/ or another
                  ;; contact's list, and `C-x d ~/' would later find ours.
                  (dired-buffers nil))
              (dired-noselect (cons "~/" paths))))
      (with-current-buffer buffer
        (rename-buffer name t)
        (setq gossip--files-peer contact)
        (setq-local revert-buffer-function #'gossip--files-revert)))
    (pop-to-buffer buffer)))

(defun gossip--files-refresh-for (peer-id)
  "Revert the gossip files Dired buffer for PEER-ID if one is open.
Deferred: reverting asks the daemon synchronously, which must not happen
inside the notification handler that called this."
  (run-at-time
   0 nil
   (lambda ()
     (dolist (buffer (buffer-list))
       (when (equal (plist-get (buffer-local-value 'gossip--files-peer buffer) :id)
                    peer-id)
         (with-current-buffer buffer (revert-buffer)))))))

(defun gossip--handle-file-received (params)
  "Announce a file saved to disk (PARAMS) and refresh its files buffer."
  (mapc #'gossip-ui--reload (gossip-ui--pages params))
  (message "gossip: saved %s to %s from %s"
           (gossip-ui--line (plist-get params :name))
           (abbreviate-file-name (or (plist-get params :path) "?"))
           (gossip-ui--line (plist-get params :from-name)))
  (gossip--files-refresh-for (plist-get params :from)))

;;; Outgoing transfers

(defvar gossip--transfers (make-hash-table :test #'equal)
  "Outgoing transfers by id, as plists from the daemon.")

(defun gossip--transfer-updated (transfer)
  "Store TRANSFER and redraw the transfers buffer if it is open.
Safe inside the notification handler: it never asks the daemon anything."
  (let ((old (gethash (plist-get transfer :id) gossip--transfers)))
    (puthash (plist-get transfer :id) (gossip-ui--transfer-updated old transfer) gossip--transfers))
  (gossip-ui--draw-home-if-any)
  (when-let* ((buffer (get-buffer "*gossip transfers*")))
    (with-current-buffer buffer
      (gossip--transfers-entries)
      (tabulated-list-print t))))

(defun gossip--transfer-progress (transfer)
  "Return the Progress column text for TRANSFER."
  (let* ((size (max 1 (or (plist-get transfer :size) 0)))
         (sent (or (plist-get transfer :sent) 0))
         (width 16)
         (filled (/ (* width sent) size)))
    (pcase (plist-get transfer :state)
      ("failed" (or (plist-get transfer :error) "failed"))
      ("waiting" "waiting for them to come online")
      ("preparing" "reading files")
      (_ (format "[%s%s] %3d%%  %s / %s"
                 (make-string filled ?#) (make-string (- width filled) ?\s)
                 (/ (* 100 sent) size)
                 (file-size-human-readable sent)
                 (file-size-human-readable size))))))

(defun gossip--transfers-entries ()
  "Fill `tabulated-list-entries' from `gossip--transfers', newest first."
  (let (entries)
    (maphash
     (lambda (id tr)
       (push (list id
                   (vector (or (plist-get tr :to-name) "?")
                           (plist-get tr :name)
                           (propertize (plist-get tr :state)
                                       'face (pcase (plist-get tr :state)
                                               ("failed" 'error)
                                               ("done" 'success)
                                               (_ 'warning)))
                           (format "%d" (plist-get tr :files))
                           (gossip--transfer-progress tr)))
             entries))
     gossip--transfers)
    (setq tabulated-list-entries
          (sort entries
                (lambda (a b)
                  (> (plist-get (gethash (car a) gossip--transfers) :started)
                     (plist-get (gethash (car b) gossip--transfers) :started)))))))

(defun gossip-transfers-refresh ()
  "Reload the outgoing transfer list from the daemon."
  (interactive)
  (clrhash gossip--transfers)
  (seq-do (lambda (tr) (puthash (plist-get tr :id) tr gossip--transfers))
          (gossip--request 'transfer/list))
  (gossip--transfers-entries)
  (tabulated-list-print t))

(defun gossip-transfers-chat ()
  "Open the chat with the recipient of the transfer at point."
  (interactive)
  (when-let* ((tr (gethash (tabulated-list-get-id) gossip--transfers)))
    (gossip-chat (list :id (plist-get tr :to) :name (plist-get tr :to-name)))))

(defvar gossip-transfers-mode-map
  (let ((map (make-sparse-keymap)))
    (define-key map (kbd "g") #'gossip-transfers-refresh)
    (define-key map (kbd "RET") #'gossip-transfers-chat)
    map)
  "Keymap for `gossip-transfers-mode'.")

(define-derived-mode gossip-transfers-mode tabulated-list-mode "gossip-transfers"
  "Live list of outgoing gossip file and folder transfers."
  (setq tabulated-list-format [("To" 14 t) ("Name" 32 t) ("State" 10 t)
                               ("Files" 6 nil :right-align t) ("Progress" 0 nil)])
  (tabulated-list-init-header))

;;;###autoload
(defun gossip-transfers ()
  "Show every outgoing file and folder transfer: recipient, state, progress.
The buffer updates live as transfers move; \\<gossip-transfers-mode-map>\\[gossip-transfers-chat] opens the recipient's chat."
  (interactive)
  (gossip-ensure)
  (with-current-buffer (get-buffer-create "*gossip transfers*")
    (gossip-transfers-mode)
    (gossip-transfers-refresh)
    (pop-to-buffer (current-buffer))))

;;;###autoload
(defun gossip-file-policy ()
  "Show the current default policy for incoming files."
  (interactive)
  (message "gossip: incoming files default=%s"
           (plist-get (plist-get (gossip--request 'status) :files) :default)))

;;;###autoload
(defun gossip-set-file-policy (policy)
  "Set the default POLICY for incoming files: accept, reject, or ask."
  (interactive (list (completing-read "Default for incoming files: "
                                      '("accept" "reject" "ask") nil t)))
  (gossip--request 'config/setFilePolicy (list :default policy))
  (message "gossip: incoming files default=%s" policy))

;;;###autoload
(defun gossip-set-contact-file-policy (contact policy)
  "Set file POLICY (accept, reject, ask, or default) for CONTACT."
  (interactive
   (list (gossip--read-contact #'gossip-ui--human-p)
         (completing-read "Files from this contact: "
                          '("accept" "reject" "ask" "default") nil t)))
  (gossip--request 'config/setContactFilePolicy
                   (list :id (plist-get contact :id) :policy policy))
  (message "gossip: files from %s: %s" (plist-get contact :name) policy))

;;;###autoload
(defun gossip-export-profile (file)
  "Export this profile (identity, contacts, chat history) to FILE."
  (interactive "FExport profile to file: ")
  (message "gossip: exported profile to %s"
           (plist-get (gossip--request 'profile/export
                                       (list :path (expand-file-name file)))
                      :path)))

;;;###autoload
(defun gossip-import-profile (file dir)
  "Import a profile archive FILE into data directory DIR.
DIR must differ from the running profile."
  (interactive "fProfile archive: \nDImport into data directory: ")
  (let ((res (gossip--request 'profile/import
                              (list :path (expand-file-name file)
                                    :data-dir (expand-file-name dir)))))
    (message "gossip: imported %s into %s - set gossip-data-directory there and restart"
             (plist-get res :node-id) (plist-get res :data-dir))))

(defun gossip-show-node-id ()
  "Show and copy this node's id."
  (interactive)
  (let ((id (gossip-node-id)))
    (kill-new id)
    (message "gossip: node id copied: %s" id)))

(defun gossip-set-name (name)
  "Set the display NAME announced to contacts."
  (interactive "sDisplay name: ")
  (gossip--request 'identity/setName (list :name name))
  (setq gossip-display-name name)
  (message "gossip: display name set to %s" name))

(defun gossip--contact-note (contact)
  "What stands between CONTACT and your messages, or an empty string."
  (let ((undelivered (or (plist-get contact :undelivered) 0)))
    (concat (when (> undelivered 0)
              (format " (%d not delivered yet)" undelivered))
            (when (eq (plist-get contact :turned-away) t)
              " (hasn't added you back)"))))

(defun gossip-list-contacts ()
  "Echo the contact list with presence and undelivered messages."
  (interactive)
  (message "%s"
           (mapconcat (lambda (c)
                        (format "%s %s%s"
                                (gossip-ui--dot c)
                                (plist-get c :name)
                                (gossip--contact-note c)))
                      (gossip-contacts) "  ")))

(defun gossip-remove-contact (contact)
  "Forget CONTACT (prompted interactively), so they can't reach you any more.
Your history with them is kept, and shows again if you add them back.  An
agent of yours that isn't running can be forgotten too, until it runs again."
  (interactive (list (gossip--read-contact
                      (lambda (c) (or (gossip-ui--own-p c) (not (gossip-ui--agent-p c)))))))
  (let ((name (plist-get contact :name)) (own (gossip-ui--own-p contact)))
    (when (and (gossip-ui--agent-p contact) (not own))
      (user-error "Agents of other people come and go with them"))
    (when (yes-or-no-p (if own (format "Forget your agent %s until it runs again? " name)
                         (format "Remove %s (%s)? " name (plist-get contact :id))))
      (gossip--request 'contact/remove (list :id (plist-get contact :id)))
      (gossip-ui--refresh)
      (message "gossip: removed %s" name))))

(defun gossip-net-check ()
  "Probe inbound direct reachability via a connected friend (dial-back)."
  (interactive)
  (let ((result (gossip--request 'net/check)))
    (message "gossip: inbound direct: %s (checked via %s)"
             (if (eq (plist-get result :inbound-direct) t)
                 "reachable"
               "NOT reachable, dial-out-only mode (VPN/NAT), peers sync when you dial them")
             (plist-get result :checked-via))
    result))

(defun gossip-status ()
  "Pop a dashboard buffer with daemon status and the redelivery queue."
  (interactive)
  (let ((status (gossip--request 'status))
        (buffer (get-buffer-create "*gossip status*")))
    (with-current-buffer buffer
      (let ((inhibit-read-only t))
        (erase-buffer)
        (special-mode)
        (insert (format "node      %s\nrelay     %s\ntor       %s\ninbound   %s\n"
                        (plist-get status :node-id)
                        (plist-get status :relay)
                        (plist-get status :tor)
                        (let ((inbound (plist-get status :inbound-direct)))
                          (cond ((eq inbound t) "direct ok")
                                ((eq inbound :json-false)
                                 "dial-out only (VPN/NAT)")
                                (t inbound)))))
        (let ((advertised (plist-get status :advertised-addrs)))
          (unless (seq-empty-p advertised)
            (insert (format "adverts   %s\n"
                            (mapconcat #'identity advertised ", ")))))
        (insert "\ncontacts\n")
        (seq-do (lambda (c)
                  (insert (format "  %s %-10s %s%s\n"
                                  (gossip-ui--dot c)
                                  (plist-get c :name)
                                  (plist-get c :id)
                                  (gossip--contact-note c))))
                (plist-get status :contacts))
        (insert "\nredelivery queue (exponential backoff)\n")
        (let ((queue (plist-get status :queue)))
          (if (seq-empty-p queue)
              (insert "  empty\n")
            (seq-do (lambda (q)
                      (insert (format "  %s -> %s  attempt %d, next in %.1fs\n"
                                      (plist-get q :msg-id)
                                      (plist-get q :to-name)
                                      (plist-get q :attempts)
                                      (plist-get q :next-in-seconds))))
                    queue)))))
    (pop-to-buffer buffer)))

;;;###autoload (autoload 'gossip-menu "gossip" nil t)
(transient-define-prefix gossip-menu ()
  "Serverless P2P messaging."
  [["Daemon"
    ("s" "start" gossip-daemon-start)
    ("k" "stop" gossip-daemon-stop)
    ("d" "status dashboard" gossip-status)
    ("p" "probe reachability" gossip-net-check)]
   ["Identity"
    ("i" "show node id" gossip-show-node-id)
    ("n" "set display name" gossip-set-name)
    ("t" "my invite ticket" gossip-my-ticket)]]
  [["Contacts"
    ("a" "add from ticket" gossip-add-contact)
    ("A" "add an agent" gossip-add-agent)
    ("x" "remove" gossip-remove-contact)
    ("l" "list with presence" gossip-list-contacts)
    ("F" "browse files exchanged" gossip-files)
    ("T" "outgoing transfers" gossip-transfers)
    ("L" "give a label" gossip-label)
    ("C" "choose a colour" gossip-colour)]
   ["Talk"
    ("h" "home" gossip)
    ("e" "everyone at once" gossip-everyone)
    ("c" "chat" gossip-chat)
    ("r" "send region" gossip-send-region)
    ("f" "send file or folder" gossip-send-file)]])

(provide 'gossip)
;; After `provide', as it needs this file in turn.
(require 'gossip-ui)
;;; gossip.el ends here
